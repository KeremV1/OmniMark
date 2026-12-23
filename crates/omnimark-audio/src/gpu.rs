//! Finds the graphics card for the engine. Only in the separate program for graphics cards
//! (feature `gpu`): without a usable card it gives up, and the app starts the normal one.

use std::ffi::CStr;

use whisper_rs::whisper_rs_sys as sys;

#[derive(Debug, Clone, PartialEq)]
pub struct Gpu {
    /// Position among the graphics devices, the way Whisper counts them.
    pub index: i32,
    /// Position among all devices.
    device: usize,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// A card with its own memory; on Apple silicon the built-in one.
    Card,
    /// Part of the processor. Often not faster than the processor itself, so not used.
    Integrated,
    Other,
}

/// The first card with its own memory. Only looks, which is quick.
pub fn find() -> Option<Gpu> {
    // SAFETY: plain queries of ggml's device list, which lives as long as the program; the
    // description is a valid C string.
    let devices = unsafe {
        (0..sys::ggml_backend_dev_count()).map(|i| {
            let device = sys::ggml_backend_dev_get(i);
            let kind = match sys::ggml_backend_dev_type(device) {
                sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU => Kind::Card,
                sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU => Kind::Integrated,
                _ => Kind::Other,
            };
            let name = CStr::from_ptr(sys::ggml_backend_dev_description(device));
            (kind, name.to_string_lossy().trim().to_string())
        })
    };
    first_card(devices)
}

/// Whisper quietly uses the processor if the card does not start. The first start can take many
/// seconds, because the driver compiles the programs for the card.
pub fn starts(gpu: &Gpu) -> bool {
    // SAFETY: the device comes from ggml's list; what was started is freed again.
    unsafe {
        let device = sys::ggml_backend_dev_get(gpu.device);
        let backend = sys::ggml_backend_dev_init(device, std::ptr::null());
        if backend.is_null() {
            return false;
        }
        sys::ggml_backend_free(backend);
    }
    true
}

fn first_card(devices: impl Iterator<Item = (Kind, String)>) -> Option<Gpu> {
    devices
        .enumerate()
        .filter(|(_, (kind, _))| *kind != Kind::Other)
        .zip(0..)
        .find(|((_, (kind, _)), _)| *kind == Kind::Card)
        .map(|((device, (_, name)), index)| Gpu {
            index,
            device,
            name,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_card_is_counted_the_way_whisper_does() {
        use Kind::{Card, Integrated, Other};
        let find = |kinds: &[Kind]| {
            let devices = kinds.iter().enumerate().map(|(i, k)| (*k, i.to_string()));
            first_card(devices).map(|gpu| (gpu.index, gpu.device, gpu.name))
        };
        assert_eq!(find(&[Other, Card, Card]), Some((0, 1, "1".into())));
        assert_eq!(find(&[Integrated, Other, Card]), Some((1, 2, "2".into())));
        assert_eq!(find(&[Integrated, Other]), None);
        assert_eq!(find(&[]), None);
    }
}
