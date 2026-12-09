//! MMDevice visibility of the PortCls topology references, independent of display names.

use super::super::{enumerator, owns_endpoint_id, Apartment};
use ::windows::{
    core::PWSTR,
    Win32::{
        Media::Audio::{eAll, IDeviceTopology, DEVICE_STATE_ACTIVE},
        System::Com::{CoTaskMemFree, CLSCTX_ALL},
    },
};
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Pair {
    pub(super) render: Option<String>,
    pub(super) capture: Option<String>,
}

impl Pair {
    pub(super) fn complete(&self) -> bool {
        self.render.is_some() && self.capture.is_some()
    }
}

pub(super) type Active = BTreeMap<u64, Pair>;

pub(super) fn active(known: &Active) -> Result<Active, String> {
    inspect(known).map_err(|error| error.to_string())
}

pub(super) fn known_direction(known: &Active, raw_id: &str) -> Option<(u64, bool)> {
    known.iter().find_map(|(&id, pair)| {
        if pair.render.as_deref() == Some(raw_id) {
            Some((id, false))
        } else if pair.capture.as_deref() == Some(raw_id) {
            Some((id, true))
        } else {
            None
        }
    })
}

fn inspect(known: &Active) -> ::windows::core::Result<Active> {
    let _apartment = Apartment::enter()?;
    let enumerator = enumerator()?;
    let mut pairs = Active::new();
    unsafe {
        let devices = enumerator.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)?;
        for index in 0..devices.GetCount()? {
            let endpoint = devices.Item(index)?;
            let raw_id = take_string(endpoint.GetId()?)?;
            let (id, capture) = match known_direction(known, &raw_id) {
                Some(identity) => identity,
                None => {
                    if !owns_endpoint_id(&raw_id) {
                        continue;
                    }
                    let connected = endpoint
                        .Activate::<IDeviceTopology>(CLSCTX_ALL, None)
                        .and_then(|topology| topology.GetConnector(0))
                        .and_then(|connector| connector.GetDeviceIdConnectedTo())
                        .and_then(|raw| take_string(raw));
                    if endpoint.GetState()? != DEVICE_STATE_ACTIVE {
                        continue;
                    }
                    let connected = connected?;
                    topology_reference(&connected).ok_or_else(|| {
                        ::windows::core::Error::new(
                            ::windows::Win32::Foundation::E_UNEXPECTED,
                            format!("Unknown cuttlefish topology: {connected}"),
                        )
                    })?
                }
            };
            let pair = pairs.entry(id).or_default();
            if capture {
                pair.capture = Some(raw_id);
            } else {
                pair.render = Some(raw_id);
            }
        }
    }
    Ok(pairs)
}

// Both GetId and GetDeviceIdConnectedTo allocate with the COM task allocator.
pub(super) unsafe fn take_string(raw: PWSTR) -> ::windows::core::Result<String> {
    let text = unsafe { raw.to_string() };
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    text.map_err(Into::into)
}

fn topology_reference(connected: &str) -> Option<(u64, bool)> {
    let reference = connected.rsplit_once('\\')?.1.to_ascii_lowercase();
    let (id, direction) = reference.strip_prefix("cf-v1-")?.split_once('-')?;
    if id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let capture = match direction {
        "r-t" => false,
        "c-t" => true,
        _ => return None,
    };
    Some((u64::from_str_radix(id, 16).ok()?, capture))
}

#[cfg(test)]
mod tests {
    use super::topology_reference;

    #[test]
    fn finds_the_id_and_direction_in_the_connected_topology_path() {
        let path = r"{2}.\\?\root#media#0000#{6994ad04-93ef-11d0-a3cc-00a0c9223196}";
        assert_eq!(
            topology_reference(&format!(r"{path}\cf-v1-0000000000005e25-r-t")),
            Some((24101, false))
        );
        assert_eq!(
            topology_reference(&format!(r"{path}\CF-V1-0000000000005E25-C-T")),
            Some((24101, true))
        );
        assert_eq!(
            topology_reference(&format!(r"{path}\cf-v1-0000000000005e25-r-w")),
            None
        );
        assert_eq!(topology_reference(&format!(r"{path}\cf-v1-5e25-r-t")), None);
    }
}
