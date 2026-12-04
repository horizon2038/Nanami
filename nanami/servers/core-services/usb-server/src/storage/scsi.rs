use super::*;

const SENSE_BYTES: usize = 18;
const MODE_BYTES: usize = 64;

pub(super) fn request_sense(
    controller: &mut Controller,
    disk: Disk,
    input: &mut Input,
) -> Result<mass_storage::Sense, RequestError> {
    let mut data = [0; SENSE_BYTES];
    let (ok, bytes) = controller.scsi(
        disk,
        &[mass_storage::REQUEST_SENSE, 0, 0, 0, SENSE_BYTES as u8, 0],
        &mut data,
        true,
        input,
    )?;
    if !ok {
        return Err(RequestError::Protocol);
    }
    mass_storage::sense(data.get(..bytes).ok_or(RequestError::Protocol)?)
        .map_err(|_| RequestError::Protocol)
}

/// A failed command is not a failed BOT transport. Fetch its sense before any
/// other SCSI command can replace it; never replay a WRITE or FLUSH.
pub(super) fn execute(
    controller: &mut Controller,
    disk: Disk,
    cdb: &[u8],
    data: &mut [u8],
    receive: bool,
    input: &mut Input,
) -> Result<usize, RequestError> {
    let (ok, bytes) = controller
        .scsi(disk, cdb, data, receive, input)
        .map_err(|error| {
            nanami_runtime::println!(
                "[usb-server] SCSI transport failed slot={} lun={} opcode={:#04x}: {}",
                disk.slot,
                disk.lun,
                cdb[0],
                error
            );
            // A BOT endpoint stall must not masquerade as a SCSI capability result.
            if matches!(error, RequestError::Unsupported) {
                RequestError::Protocol
            } else {
                error
            }
        })?;
    if ok {
        return Ok(bytes);
    }
    let sense = request_sense(controller, disk, input).map_err(|error| {
        nanami_runtime::println!(
            "[usb-server] SCSI sense failed slot={} lun={} opcode={:#04x}: {}",
            disk.slot,
            disk.lun,
            cdb[0],
            error
        );
        error
    })?;
    nanami_runtime::println!(
        "[usb-server] SCSI failed slot={} lun={} opcode={:#04x} key={:#04x} asc={:#04x} ascq={:#04x} deferred={}",
        disk.slot, disk.lun, cdb[0], sense.key, sense.asc, sense.ascq, sense.deferred
    );
    if sense.unsupported() {
        Err(RequestError::Unsupported)
    } else {
        Err(RequestError::Protocol)
    }
}

pub(super) fn write_cache(
    controller: &mut Controller,
    disk: Disk,
    input: &mut Input,
) -> Result<Option<bool>, RequestError> {
    // Query current values, not changeable masks or power-on defaults. Some
    // devices only implement one command size. No MODE SELECT is performed.
    let mut six = [0; 6];
    six[0] = mass_storage::MODE_SENSE_6;
    six[2] = mass_storage::CACHING_PAGE;
    six[4] = MODE_BYTES as u8;
    let mut ten = [0; 10];
    ten[0] = mass_storage::MODE_SENSE_10;
    ten[2] = mass_storage::CACHING_PAGE;
    ten[8] = MODE_BYTES as u8;
    for cdb in [&six[..], &ten[..]] {
        let mut data = [0; MODE_BYTES];
        let bytes = match execute(controller, disk, cdb, &mut data, true, input) {
            Ok(bytes) => bytes,
            Err(RequestError::Unsupported) => continue,
            Err(error) => {
                if !controller.disk_present(disk) {
                    return Err(error);
                }
                // This optional read-only query cannot establish durability.
                // Keep FLUSH mandatory, but do not prevent mounting for reads.
                continue;
            }
        };
        let data = data.get(..bytes).ok_or(RequestError::Protocol)?;
        match mass_storage::write_cache_enabled(data, cdb[0] == mass_storage::MODE_SENSE_10) {
            Ok(Some(enabled)) => return Ok(Some(enabled)),
            Ok(None) => {}
            Err(()) => nanami_runtime::println!(
                "[usb-server] malformed cache mode page slot={} lun={} opcode={:#04x}; cache remains unknown",
                disk.slot, disk.lun, cdb[0]
            ),
        }
    }
    Ok(None)
}
