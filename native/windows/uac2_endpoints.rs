use super::super::super::{enumerator, Apartment};
use super::super::endpoints::{known_direction, take_string, Active};
use std::collections::BTreeSet;
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_DevNode_Registry_PropertyW, CM_Get_Device_IDW, CM_Get_Parent,
            CM_Locate_DevNodeW, CM_DRP_HARDWAREID, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
            MAX_DEVICE_ID_LEN,
        },
        Media::Audio::{eAll, eCapture, eRender, IMMEndpoint, DEVICE_STATE_ACTIVE},
    },
};

fn logical_id(instance: &str) -> Option<u64> {
    let (device, serial) = instance.rsplit_once('\\')?;
    if !device.eq_ignore_ascii_case(r"USB\VID_FFFF&PID_C7F0") {
        return None;
    }
    let (_, digits) = serial.rsplit_once('-')?;
    if digits.len() != 16 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let id = u64::from_str_radix(digits, 16).ok()?;
    (id != 0 && serial.eq_ignore_ascii_case(&cuttlefish_uac2::serial(id))).then_some(id)
}

fn usbip_controller(node: u32) -> bool {
    let mut ids = [0u16; MAX_DEVICE_ID_LEN as usize];
    let mut bytes = std::mem::size_of_val(&ids) as u32;
    let result = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            node,
            CM_DRP_HARDWAREID,
            None,
            Some(ids.as_mut_ptr().cast()),
            &mut bytes,
            0,
        )
    };
    result == CR_SUCCESS
        && ids[..bytes as usize / 2]
            .split(|&c| c == 0)
            .any(|s| String::from_utf16_lossy(s).eq_ignore_ascii_case(r"ROOT\USBIP_WIN2\UDE"))
}

pub(super) fn endpoint_id(raw: &str) -> Option<u64> {
    if raw.contains('\0') {
        return None;
    }
    let instance: Vec<_> = r"SWD\MMDEVAPI\"
        .encode_utf16()
        .chain(raw.encode_utf16())
        .chain([0])
        .collect();
    let mut node = 0;
    if unsafe {
        CM_Locate_DevNodeW(
            &mut node,
            PCWSTR(instance.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    } != CR_SUCCESS
    {
        return None;
    }
    let mut usb = None;
    let mut name = [0; MAX_DEVICE_ID_LEN as usize];
    loop {
        let mut parent = 0;
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS {
            return None;
        }
        node = parent;
        if usb.is_some() {
            if usbip_controller(node) {
                return usb;
            }
        } else if unsafe { CM_Get_Device_IDW(node, &mut name, 0) } == CR_SUCCESS {
            let len = name.iter().position(|&c| c == 0)?;
            usb = logical_id(&String::from_utf16_lossy(&name[..len]));
        }
    }
}

pub(super) fn active(known: &Active) -> Result<Active, String> {
    inspect(known).map_err(|error| format!("无法枚举 Windows UAC2 播放/录音端点：{error}"))
}

fn inspect(known: &Active) -> windows::core::Result<Active> {
    let _apartment = Apartment::enter()?;
    let mut pairs = Active::new();
    let mut seen = BTreeSet::new();
    unsafe {
        let devices = enumerator()?.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)?;
        for index in 0..devices.GetCount()? {
            let device = devices.Item(index)?;
            let raw = take_string(device.GetId()?)?;
            let (id, capture) = if let Some(id) = endpoint_id(&raw) {
                let flow = device.cast::<IMMEndpoint>()?.GetDataFlow()?;
                if flow != eRender && flow != eCapture {
                    continue;
                }
                (id, flow == eCapture)
            } else if let Some(identity) = known_direction(known, &raw) {
                identity
            } else {
                continue;
            };
            let pair = pairs.entry(id).or_default();
            let side = if capture {
                &mut pair.capture
            } else {
                &mut pair.render
            };
            *side = seen.insert((id, capture)).then_some(raw);
        }
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::logical_id;

    #[test]
    fn exact_usb_device_and_descriptor_serial_are_both_required() {
        let instance = r"USB\VID_FFFF&PID_C7F0\CF-UAC2-0123456789ABCDEF";
        assert_eq!(
            logical_id(&instance.to_ascii_lowercase()),
            Some(0x0123456789abcdef)
        );
        for wrong in [
            instance.replace("FFFF", "C7F0"),
            instance.replace("C7F0", "C7F1"),
            instance.replace("C7F0", "C7F0&MI_00"),
            instance.replace("CF-", "OTHER-"),
            instance.replace("0123", "123"),
            instance.replace("EF", "EG"),
            format!("{instance}0"),
            instance.replace("0123456789ABCDEF", "0000000000000000"),
        ] {
            assert_eq!(logical_id(&wrong), None, "{wrong}");
        }
    }
}
