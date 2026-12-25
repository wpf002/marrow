//! The cases for what all drivers build on, and for machines without devices.

use super::{DEFAULT_MEMORY, boot_case, check_boot, check_case};
use crate::harness::TestCase;
use crate::rig::Devices;

pub const ALL: &[TestCase] = &[
    TestCase {
        rig: Some(|_| {
            Ok(Box::new(Devices(&[
                // No bridge leads to the buses of this one.
                "-device",
                "pxb-pcie,id=second,bus=pcie.0,bus_nr=128",
                "-device",
                "pcie-root-port,id=bridge,bus=second,chassis=1",
                "-device",
                "edu,bus=bridge",
            ])))
        }),
        ..check_case("pci", "pci", "[info] test passed: pci", DEFAULT_MEMORY)
    },
    check_case("timed-wait", "timed-wait", "[info] test passed: timed-wait", DEFAULT_MEMORY),
    TestCase {
        machine: "q35,i8042=off,sata=off,usb=off",
        image_interface: "virtio",
        ..boot_case("boot-without-devices", check_boot)
    },
    // This machine has no PCI Express, so the kernel can't see any PCI device.
    TestCase {
        machine: "pc,i8042=off",
        required_line: Some("[info] no PCI Express configuration space, so no PCI devices"),
        ..boot_case("boot-without-pci-express", check_boot)
    },
];
