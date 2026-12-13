use crate::error::TransportError;

/// Represents a parsed HID Report Descriptor item category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidReportKind {
    Input,
    Output,
    Feature,
}

impl HidReportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Output => "Output",
            Self::Feature => "Feature",
        }
    }
}

/// Summary of an opened HID Collection block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidCollectionInfo {
    pub kind_code: u8,
    pub kind_name: &'static str,
    pub usage_page: u16,
    pub usages: Vec<u32>,
    pub depth: usize,
}

/// A parsed Input/Output/Feature report field with its active HID global/local state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidReportField {
    pub kind: HidReportKind,
    pub report_id: Option<u8>,
    pub usage_page: u16,
    pub usages: Vec<u32>,
    pub usage_min: Option<u32>,
    pub usage_max: Option<u32>,
    pub logical_min: i64,
    pub logical_max: i64,
    pub report_size: u32,
    pub report_count: u32,
    pub flags: u32,
    pub collection_index: Option<usize>,
    pub collection_usage_page: Option<u16>,
    pub collection_usages: Vec<u32>,
}

/// Result of matching a Vendor-Defined Collection + Feature Report ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorFeatureMatch {
    pub collection: HidCollectionInfo,
    pub field: HidReportField,
}

/// Complete parsed representation of a HID Report Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHidDescriptor {
    pub raw_len: usize,
    pub collections: Vec<HidCollectionInfo>,
    pub fields: Vec<HidReportField>,
}

impl ParsedHidDescriptor {
    /// Finds a Feature Report matching the specified `usage_page` (for example `0xFF00`)
    /// and `report_id` (for example `0x0E`).
    pub fn find_vendor_feature_report(
        &self,
        usage_page: u16,
        report_id: u8,
    ) -> Option<VendorFeatureMatch> {
        let field = self.fields.iter().find(|f| {
            f.kind == HidReportKind::Feature
                && f.report_id == Some(report_id)
                && (f.usage_page == usage_page || f.collection_usage_page == Some(usage_page))
        })?;

        let collection = field
            .collection_index
            .and_then(|idx| self.collections.get(idx))
            .cloned()
            .unwrap_or(HidCollectionInfo {
                kind_code: 0,
                kind_name: "None",
                usage_page: field.usage_page,
                usages: Vec::new(),
                depth: 0,
            });

        Some(VendorFeatureMatch {
            collection,
            field: field.clone(),
        })
    }
}

#[derive(Debug, Clone, Default)]
struct GlobalState {
    usage_page: u16,
    logical_min: i64,
    logical_max: i64,
    report_size: u32,
    report_count: u32,
    report_id: Option<u8>,
}

#[derive(Debug, Clone, Default)]
struct LocalState {
    usages: Vec<u32>,
    usage_min: Option<u32>,
    usage_max: Option<u32>,
}

/// Parses raw HID Report Descriptor bytes according to the USB HID 1.11 specification.
pub fn parse_hid_report_descriptor(bytes: &[u8]) -> Result<ParsedHidDescriptor, TransportError> {
    if bytes.is_empty() {
        return Err(TransportError::ParseError {
            context: "HID report descriptor".to_string(),
            detail: "descriptor is empty".to_string(),
        });
    }

    let mut pos = 0usize;
    let mut global = GlobalState::default();
    let mut global_stack: Vec<GlobalState> = Vec::new();
    let mut local = LocalState::default();
    let mut collection_stack: Vec<(usize, HidCollectionInfo)> = Vec::new();

    let mut collections = Vec::new();
    let mut fields = Vec::new();

    while pos < bytes.len() {
        let prefix = bytes[pos];
        pos += 1;

        // Long item format (0xFE)
        if prefix == 0xFE {
            if pos + 2 > bytes.len() {
                return Err(TransportError::ParseError {
                    context: "HID report descriptor".to_string(),
                    detail: format!("truncated long item header at byte {}", pos - 1),
                });
            }
            let data_size = usize::from(bytes[pos]);
            pos += 2; // bDataSize + bLongItemTag
            if pos + data_size > bytes.len() {
                return Err(TransportError::ParseError {
                    context: "HID report descriptor".to_string(),
                    detail: format!("truncated long item payload at byte {pos}"),
                });
            }
            pos += data_size;
            continue;
        }

        // Short item format
        let size_code = prefix & 0x03;
        let data_len = match size_code {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 4,
            _ => unreachable!(),
        };
        let item_type = (prefix >> 2) & 0x03;
        let tag = (prefix >> 4) & 0x0F;

        if pos + data_len > bytes.len() {
            return Err(TransportError::ParseError {
                context: "HID report descriptor".to_string(),
                detail: format!(
                    "truncated short item at byte {}: expected {data_len} payload bytes, {} remaining",
                    pos - 1,
                    bytes.len() - pos
                ),
            });
        }

        let payload = &bytes[pos..pos + data_len];
        pos += data_len;

        let uval = decode_unsigned(payload);
        let sval = decode_signed(payload);

        match item_type {
            // Main items
            0 => match tag {
                0x08..=0x09 | 0x0B => {
                    let kind = match tag {
                        0x08 => HidReportKind::Input,
                        0x09 => HidReportKind::Output,
                        0x0B => HidReportKind::Feature,
                        _ => unreachable!(),
                    };
                    let top_col = collection_stack.last();
                    fields.push(HidReportField {
                        kind,
                        report_id: global.report_id,
                        usage_page: global.usage_page,
                        usages: std::mem::take(&mut local.usages),
                        usage_min: local.usage_min.take(),
                        usage_max: local.usage_max.take(),
                        logical_min: global.logical_min,
                        logical_max: global.logical_max,
                        report_size: global.report_size,
                        report_count: global.report_count,
                        flags: uval,
                        collection_index: top_col.map(|(idx, _)| *idx),
                        collection_usage_page: top_col.map(|(_, c)| c.usage_page),
                        collection_usages: top_col
                            .map(|(_, c)| c.usages.clone())
                            .unwrap_or_default(),
                    });
                }
                0x0A => {
                    let kind_code = uval as u8;
                    let col = HidCollectionInfo {
                        kind_code,
                        kind_name: collection_kind_name(kind_code),
                        usage_page: global.usage_page,
                        usages: std::mem::take(&mut local.usages),
                        depth: collection_stack.len(),
                    };
                    local.usage_min = None;
                    local.usage_max = None;
                    let idx = collections.len();
                    collections.push(col.clone());
                    collection_stack.push((idx, col));
                }
                0x0C => {
                    collection_stack.pop();
                    local = LocalState::default();
                }
                _ => {
                    local = LocalState::default();
                }
            },
            // Global items
            1 => match tag {
                0x00 => global.usage_page = uval as u16,
                0x01 => global.logical_min = sval,
                0x02 => global.logical_max = sval,
                0x07 => global.report_size = uval,
                0x08 => global.report_id = Some(uval as u8),
                0x09 => global.report_count = uval,
                0x0A => global_stack.push(global.clone()),
                0x0B => {
                    if let Some(prev) = global_stack.pop() {
                        global = prev;
                    }
                }
                _ => {}
            },
            // Local items
            2 => match tag {
                0x00 => local.usages.push(uval),
                0x01 => local.usage_min = Some(uval),
                0x02 => local.usage_max = Some(uval),
                _ => {}
            },
            _ => {}
        }
    }

    Ok(ParsedHidDescriptor {
        raw_len: bytes.len(),
        collections,
        fields,
    })
}

fn decode_unsigned(payload: &[u8]) -> u32 {
    match payload.len() {
        0 => 0,
        1 => u32::from(payload[0]),
        2 => u32::from(u16::from_le_bytes([payload[0], payload[1]])),
        4 => u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]),
        _ => 0,
    }
}

fn decode_signed(payload: &[u8]) -> i64 {
    match payload.len() {
        0 => 0,
        1 => i64::from(payload[0] as i8),
        2 => i64::from(i16::from_le_bytes([payload[0], payload[1]])),
        4 => i64::from(i32::from_le_bytes([
            payload[0], payload[1], payload[2], payload[3],
        ])),
        _ => 0,
    }
}

fn collection_kind_name(code: u8) -> &'static str {
    match code {
        0x00 => "Physical",
        0x01 => "Application",
        0x02 => "Logical",
        0x03 => "Report",
        0x04 => "Named Array",
        0x05 => "Usage Switch",
        0x06 => "Usage Modifier",
        0x80..=0xFF => "Vendor-Defined",
        _ => "Reserved",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact first 90 bytes of ASUE1301:00 04F3:3128 report descriptor captured
    /// from `/sys/bus/hid/devices/0018:04F3:3128.0006/report_descriptor`.
    const X415EA_PREFIX_DESC: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19,
        0x01, 0x29, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, 0x95, 0x06,
        0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75,
        0x08, 0x95, 0x03, 0x81, 0x06, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x95, 0x01, 0x81, 0x06, 0x75,
        0x08, 0x95, 0x03, 0x81, 0x03, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x01, 0x85, 0x0e, 0x09, 0xc5,
        0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x04, 0xb1, 0x02, 0xc0,
    ];

    #[test]
    fn parses_vendor_defined_feature_report_0x0e() {
        let parsed = parse_hid_report_descriptor(X415EA_PREFIX_DESC).expect("valid descriptor");
        let matched = parsed
            .find_vendor_feature_report(0xFF00, 0x0E)
            .expect("should find vendor feature report 0x0E");

        assert_eq!(matched.field.usage_page, 0xFF00);
        assert_eq!(matched.collection.usage_page, 0x0001);
        assert_eq!(matched.collection.kind_name, "Application");
        assert_eq!(matched.field.report_id, Some(0x0E));
        assert_eq!(matched.field.kind, HidReportKind::Feature);
        assert_eq!(matched.field.usages, vec![0x01, 0xC5]);
        assert_eq!(matched.field.report_size, 8);
        assert_eq!(matched.field.report_count, 4);
        assert_eq!(matched.field.logical_min, 0);
        assert_eq!(matched.field.logical_max, 255);
    }

    #[test]
    fn rejects_empty_and_truncated_descriptors() {
        assert!(matches!(
            parse_hid_report_descriptor(&[]),
            Err(TransportError::ParseError { .. })
        ));
        // Short item 0x06 expects 2 bytes, only 1 provided.
        assert!(matches!(
            parse_hid_report_descriptor(&[0x06, 0x00]),
            Err(TransportError::ParseError { .. })
        ));
        // Long item 0xFE with missing size.
        assert!(matches!(
            parse_hid_report_descriptor(&[0xFE]),
            Err(TransportError::ParseError { .. })
        ));
    }
}
