//! MMC2 (mapper 9) et MMC4 (mapper 10) : banques CHR choisies par des loquets lus par le PPU.
// wiki: MMC2 ; wiki: MMC4

use crate::cartridge::Cartridge;
use crate::mapper::{lire_banque, ChrMemory, Mapper, Mirroring};

/// Cartouche PxROM (MMC2) ou FxROM (MMC4).
pub struct Mmc2 {
    mmc4: bool,
    prg_rom: Vec<u8>,
    prg_ram: Vec<u8>,
    chr: ChrMemory,
    prg_bank: u8,
    /// Banques de 4 Ko : [moitie][loquet] ; loquet 0 = $FD, 1 = $FE.
    chr_banks: [[u8; 2]; 2],
    loquets: [usize; 2],
    mirroring: Mirroring,
    has_battery: bool,
}

impl Mmc2 {
    pub fn new(cart: Cartridge) -> Self {
        Mmc2 {
            mmc4: cart.mapper_id == 10,
            chr: ChrMemory::from_cart(&cart),
            prg_ram: vec![0; 8 * 1024],
            prg_bank: 0,
            chr_banks: [[0; 2]; 2],
            loquets: [1, 1],
            mirroring: cart.mirroring,
            has_battery: cart.has_battery,
            prg_rom: cart.prg_rom,
        }
    }

    fn prg_read(&self, addr: u16) -> Option<u8> {
        let banque = usize::from(self.prg_bank);
        if self.mmc4 {
            // 16 Ko commutables puis derniere banque de 16 Ko.
            let n = (self.prg_rom.len() / 16384).max(1);
            let b = if addr < 0xC000 { banque } else { n - 1 };
            lire_banque(&self.prg_rom, 16384, b, addr)
        } else {
            // 8 Ko commutables puis les trois dernieres banques.
            let n = (self.prg_rom.len() / 8192).max(4);
            let b = if addr < 0xA000 {
                banque
            } else {
                n - 4 + usize::from((addr - 0x8000) >> 13)
            };
            lire_banque(&self.prg_rom, 8192, b, addr)
        }
    }

    fn chr_offset(&self, addr: u16) -> usize {
        let m = usize::from((addr >> 12) & 1);
        usize::from(self.chr_banks[m][self.loquets[m]]) * 4096 + usize::from(addr & 0x0FFF)
    }

    /// Loquets mis a jour APRES la lecture des tuiles $FD / $FE.
    fn maj_loquets(&mut self, addr: u16) {
        let a = addr & 0x1FFF;
        let moitie = usize::from(a >> 12);
        // MMC2 : la moitie basse ne reagit qu'a l'adresse exacte $0FD8 / $0FE8.
        let masque = if self.mmc4 || moitie == 1 {
            0x0FF8
        } else {
            0x0FFF
        };
        match a & masque {
            0x0FD8 => self.loquets[moitie] = 0,
            0x0FE8 => self.loquets[moitie] = 1,
            _ => {}
        }
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        match addr {
            0x6000..=0x7FFF => Some(self.prg_ram[usize::from(addr & 0x1FFF)]),
            0x8000..=0xFFFF => self.prg_read(addr),
            _ => None,
        }
    }
}

impl Mapper for Mmc2 {
    fn etat(&mut self, f: &mut crate::etat::Flux) {
        crate::etat::Champ::etat(self, f)
    }
    fn cpu_read(&mut self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_peek(&self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_write(&mut self, addr: u16, value: u8) {
        let v = value & 0x1F;
        match addr {
            0x6000..=0x7FFF => self.prg_ram[usize::from(addr & 0x1FFF)] = value,
            0xA000..=0xAFFF => self.prg_bank = value & 0x0F,
            0xB000..=0xBFFF => self.chr_banks[0][0] = v,
            0xC000..=0xCFFF => self.chr_banks[0][1] = v,
            0xD000..=0xDFFF => self.chr_banks[1][0] = v,
            0xE000..=0xEFFF => self.chr_banks[1][1] = v,
            0xF000..=0xFFFF => {
                self.mirroring = if value & 1 == 0 {
                    Mirroring::Vertical
                } else {
                    Mirroring::Horizontal
                };
            }
            _ => {}
        }
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        let value = self.chr.read(self.chr_offset(addr));
        self.maj_loquets(addr);
        value
    }

    fn ppu_write(&mut self, addr: u16, value: u8) {
        let o = self.chr_offset(addr);
        self.chr.write(o, value);
    }

    fn ppu_peek(&self, addr: u16) -> u8 {
        self.chr.read(self.chr_offset(addr))
    }

    fn mirroring(&self) -> Mirroring {
        self.mirroring
    }

    fn battery_ram(&self) -> Option<&[u8]> {
        self.has_battery.then_some(self.prg_ram.as_slice())
    }

    fn load_battery_ram(&mut self, data: &[u8]) {
        let n = data.len().min(self.prg_ram.len());
        self.prg_ram[..n].copy_from_slice(&data[..n]);
    }
}

crate::etat_struct!(Mmc2 { prg_ram, chr, prg_bank, chr_banks, loquets, mirroring } hors { mmc4, prg_rom, has_battery });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    #[test]
    fn mmc2_prg_et_loquets() {
        let mut m = Mmc2::new(cart(9, 16, 128));
        m.cpu_write(0xA000, 5);
        assert_eq!(m.cpu_read(0x8000), Some(5));
        assert_eq!(m.cpu_read(0xA000), Some(13));
        assert_eq!(m.cpu_read(0xE000), Some(15));
        m.cpu_write(0xB000, 1);
        m.cpu_write(0xC000, 2);
        assert_eq!(m.ppu_read(0x0000), 8); // loquet $FE au depart
        assert_eq!(m.ppu_read(0x0FD8), 11); // lu avec l'ancienne banque
        assert_eq!(m.ppu_read(0x0000), 4);
        m.ppu_read(0x0FE9); // MMC2 : $0FE9 ne bascule pas la moitie basse
        assert_eq!(m.ppu_read(0x0000), 4);
        m.ppu_read(0x0FE8);
        assert_eq!(m.ppu_read(0x0000), 8);
    }

    #[test]
    fn mmc4_prg_16k() {
        let mut m = Mmc2::new(cart(10, 16, 128));
        m.cpu_write(0xA000, 3);
        assert_eq!(m.cpu_read(0x8000), Some(6));
        assert_eq!(m.cpu_read(0xC000), Some(14));
        m.cpu_write(0xD000, 7);
        m.ppu_read(0x1FDA);
        assert_eq!(m.ppu_read(0x1000), 28);
    }
}
