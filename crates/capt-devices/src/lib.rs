#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// CAPT 1, SCoA compression.
    Scoa,
    /// CAPT with Hi-SCoA compression.
    HiScoa,
    /// Samsung SPL / QPDL v3.
    Qpdl,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Scoa => "SCoA",
            Protocol::HiScoa => "Hi-SCoA",
            Protocol::Qpdl => "QPDL v3 (SPL)",
        }
    }

    /// Whether this build carries an encoder for the family.
    pub fn implemented(self) -> bool {
        matches!(self, Protocol::Scoa | Protocol::Qpdl)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Device {
    /// USB vendor and product id, when it is known for certain.
    pub usb: Option<(u16, u16)>,
    /// Fragment of the Windows device instance, lower case, dashes optional.
    pub instance: &'static str,
    pub name: &'static str,
    pub protocol: Protocol,
    /// Native raster resolution, dots per inch.
    pub dpi: u32,
    /// A sheet of this model has actually come out of this project.
    pub tested: bool,
}

impl Device {
    /// Can the capsule send a page to this model right now?
    pub fn ready(&self) -> bool {
        self.protocol.implemented() && self.tested
    }
}

pub const DEVICES: &[Device] = &[
    Device {
        usb: Some((0x04e8, 0x3321)),
        instance: "samsungxpressm2026",
        name: "Samsung Xpress M2026",
        protocol: Protocol::Qpdl,
        dpi: 600,
        tested: true,
    },
    Device {
        usb: None,
        instance: "canonlbp-800",
        name: "Canon LBP-800",
        protocol: Protocol::Scoa,
        dpi: 600,
        tested: false,
    },
    Device {
        usb: Some((0x04a9, 0x260a)),
        instance: "canonlbp-810",
        name: "Canon LBP-810",
        protocol: Protocol::Scoa,
        dpi: 600,
        tested: true,
    },
    Device {
        usb: Some((0x04a9, 0x262b)),
        instance: "canonlbp-1120",
        name: "Canon LBP-1120",
        protocol: Protocol::Scoa,
        dpi: 600,
        tested: false,
    },
    Device {
        usb: Some((0x04a9, 0x2617)),
        instance: "canonlbp-1210",
        name: "Canon LBP-1210",
        protocol: Protocol::Scoa,
        dpi: 600,
        tested: false,
    },
    Device {
        usb: Some((0x04a9, 0x2636)),
        instance: "canonlbp-3200",
        name: "Canon LBP-3200",
        protocol: Protocol::Scoa,
        dpi: 600,
        tested: false,
    },
    Device {
        usb: Some((0x04a9, 0x2676)),
        instance: "canonlbp-2900",
        name: "Canon LBP-2900",
        protocol: Protocol::HiScoa,
        dpi: 600,
        tested: false,
    },
    Device {
        usb: Some((0x04a9, 0x266a)),
        instance: "canonlbp-3000",
        name: "Canon LBP-3000",
        protocol: Protocol::HiScoa,
        dpi: 600,
        tested: false,
    },
];

fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '&')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn from_instance_id(text: &str) -> Option<&'static Device> {
    let key = squash(text);
    DEVICES.iter().find(|device| {
        if let Some((vid, pid)) = device.usb {
            let id = format!("vid{vid:04x}&pid{pid:04x}");
            if key.contains(&id) {
                return true;
            }
        }
        key.contains(&squash(device.instance))
    })
}

pub fn ready_default() -> Option<&'static Device> {
    DEVICES.iter().find(|device| device.ready())
}
