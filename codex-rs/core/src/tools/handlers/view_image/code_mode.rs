use crate::tools::context::ToolCallSource;

/// History uses the opaque type to recognize originals for replay. JavaScript
/// receives the original bytes directly, before prompt image preparation.
pub(super) fn media_type(source: &ToolCallSource, bytes: &[u8]) -> &'static str {
    if matches!(source, ToolCallSource::CodeMode { .. })
        && let Ok(format) = image::guess_format(bytes)
    {
        return format.to_mime_type();
    }
    "application/octet-stream"
}
