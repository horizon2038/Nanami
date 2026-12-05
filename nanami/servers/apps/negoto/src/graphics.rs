use alloc::string::String;
use nanami_client::uapi::alter::FramebufferSize;

pub const RESOLUTION_ANNOTATION: &str = "io.nanami.graphics.resolution";

pub fn resolution(
    graphics: bool,
    override_value: Option<&str>,
    annotation: Option<&str>,
) -> Result<Option<FramebufferSize>, String> {
    let Some(value) = override_value.or(annotation) else {
        return Ok(None);
    };
    if !graphics {
        return Err("resolution requires io.nanami.graphics=true".into());
    }
    FramebufferSize::parse(value.as_bytes())
        .map(Some)
        .ok_or_else(|| "resolution must be a valid WIDTHxHEIGHT".into())
}
