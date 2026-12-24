//! Locates the ACPI root pointer in the UEFI configuration table.

use uefi::table::cfg::ConfigTableEntry;

/// Physical address of the root pointer, or 0 if the firmware lists none. The ACPI 2.0 entry
/// wins because it leads to the 64-bit XSDT.
pub fn find_rsdp(tables: &[ConfigTableEntry]) -> u64 {
    let address_of =
        |guid| tables.iter().find(|entry| entry.guid == guid).map(|entry| entry.address as u64);
    address_of(ConfigTableEntry::ACPI2_GUID)
        .or_else(|| address_of(ConfigTableEntry::ACPI_GUID))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ptr::without_provenance;

    fn entry(guid: uefi::Guid, address: usize) -> ConfigTableEntry {
        ConfigTableEntry { guid, address: without_provenance(address) }
    }

    #[test]
    fn prefers_acpi_2_regardless_of_order() {
        let old = entry(ConfigTableEntry::ACPI_GUID, 0x1000);
        let new = entry(ConfigTableEntry::ACPI2_GUID, 0x2000);
        let other = entry(ConfigTableEntry::SMBIOS_GUID, 0x3000);
        assert_eq!(find_rsdp(&[old.clone(), other.clone(), new.clone()]), 0x2000);
        assert_eq!(find_rsdp(&[new, old.clone()]), 0x2000);
        assert_eq!(find_rsdp(&[other.clone(), old]), 0x1000);
        assert_eq!(find_rsdp(&[other]), 0);
    }
}
