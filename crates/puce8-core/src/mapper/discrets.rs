//! Cartes a logique discrete : AxROM (7), Color Dreams (11), BNROM / NINA-001 (34), GxROM (66).
// wiki: AxROM ; wiki: Color_Dreams ; wiki: INES_Mapper_034 ; wiki: GxROM

use crate::cartridge::Cartridge;
use crate::mapper::{lire_banque, ChrMemory, Mapper, Mirroring};

const PRG_32K: usize = 32 * 1024;

/// Variante de carte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Carte {
    AxRom,
    ColorDreams,
    BnRom,
    Nina001,
    GxRom,
}

/// PRG de 32 Ko banke, CHR de 8 Ko (ou 2 x 4 Ko pour NINA-001).
pub struct Discret {
    carte: Carte,
    prg_rom: Vec<u8>,
    chr: ChrMemory,
    prg_ram: Vec<u8>,
    prg_bank: usize,
    /// Banques CHR de 4 Ko vues en $0000 et $1000.
    chr_banks: [usize; 2],
    mirroring: Mirroring,
    has_battery: bool,
}

impl Discret {
    pub fn new(cart: Cartridge) -> Self {
        let chr = ChrMemory::from_cart(&cart);
        let carte = match cart.mapper_id {
            7 => Carte::AxRom,
            11 => Carte::ColorDreams,
            66 => Carte::GxRom,
            // 34 : sous-mapper 1 = NINA-001, 2 = BNROM ; sinon CHR de plus de 8 Ko = NINA-001.
            _ if cart.submapper == 1 || (cart.submapper == 0 && cart.chr_rom.len() > 8192) => {
                Carte::Nina001
            }
            _ => Carte::BnRom,
        };
        Discret {
            carte,
            chr,
            prg_ram: vec![0; 8 * 1024],
            prg_bank: 0,
            chr_banks: [0, 1],
            mirroring: if carte == Carte::AxRom {
                Mirroring::SingleScreenLower
            } else {
                cart.mirroring
            },
            has_battery: cart.has_battery,
            prg_rom: cart.prg_rom,
        }
    }

    fn chr_offset(&self, addr: u16) -> usize {
        self.chr_banks[usize::from((addr >> 12) & 1)] * 4096 + usize::from(addr & 0x0FFF)
    }

    fn chr_8k(&mut self, banque: usize) {
        self.chr_banks = [banque * 2, banque * 2 + 1];
    }

    fn read_at(&self, addr: u16) -> Option<u8> {
        match addr {
            0x6000..=0x7FFF if self.carte != Carte::AxRom => {
                Some(self.prg_ram[usize::from(addr & 0x1FFF)])
            }
            0x8000..=0xFFFF => lire_banque(&self.prg_rom, PRG_32K, self.prg_bank, addr),
            _ => None,
        }
    }
}

impl Mapper for Discret {
    fn etat(&mut self, f: &mut crate::etat::Flux) {
        crate::etat::Champ::etat(self, f)
    }
    fn cpu_read(&mut self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    fn cpu_peek(&self, addr: u16) -> Option<u8> {
        self.read_at(addr)
    }

    // SIMPLIFICATION: pas de conflits de bus.
    fn cpu_write(&mut self, addr: u16, value: u8) {
        if (0x6000..=0x7FFF).contains(&addr) && self.carte != Carte::AxRom {
            self.prg_ram[usize::from(addr & 0x1FFF)] = value;
            if self.carte == Carte::Nina001 {
                match addr {
                    0x7FFD => self.prg_bank = usize::from(value & 1),
                    0x7FFE => self.chr_banks[0] = usize::from(value & 0x0F),
                    0x7FFF => self.chr_banks[1] = usize::from(value & 0x0F),
                    _ => {}
                }
            }
        }
        if addr < 0x8000 {
            return;
        }
        match self.carte {
            Carte::AxRom => {
                self.prg_bank = usize::from(value & 0x0F);
                self.mirroring = if value & 0x10 == 0 {
                    Mirroring::SingleScreenLower
                } else {
                    Mirroring::SingleScreenUpper
                };
            }
            Carte::ColorDreams => {
                self.prg_bank = usize::from(value & 0x03);
                self.chr_8k(usize::from(value >> 4));
            }
            Carte::GxRom => {
                self.prg_bank = usize::from((value >> 4) & 0x03);
                self.chr_8k(usize::from(value & 0x03));
            }
            Carte::BnRom => self.prg_bank = usize::from(value),
            Carte::Nina001 => {}
        }
    }

    fn ppu_read(&mut self, addr: u16) -> u8 {
        self.chr.read(self.chr_offset(addr))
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

crate::etat_struct!(Discret { chr, prg_ram, prg_bank, chr_banks, mirroring } hors { carte, prg_rom, has_battery });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapper::essais::cart;

    #[test]
    fn axrom_banque_32k_et_ecran_unique() {
        let mut m = Discret::new(cart(7, 16, 0));
        assert_eq!(m.cpu_read(0xE000), Some(3));
        m.cpu_write(0x8000, 0x12);
        assert_eq!(m.cpu_read(0x8000), Some(8)); // banque 32 Ko 2 = banques 8 Ko 8..11
        assert_eq!(m.mirroring(), Mirroring::SingleScreenUpper);
    }

    #[test]
    fn prg_16k_en_miroir() {
        let mut m = Discret::new(cart(7, 2, 0));
        assert_eq!(m.cpu_read(0x8000), Some(0));
        assert_eq!(m.cpu_read(0xE000), Some(1));
    }

    #[test]
    fn color_dreams_prg_bas_chr_haut() {
        let mut m = Discret::new(cart(11, 16, 128));
        m.cpu_write(0x8000, 0x31);
        assert_eq!(m.cpu_read(0x8000), Some(4));
        assert_eq!(m.ppu_read(0x0000), 24);
    }

    #[test]
    fn gxrom_prg_haut_chr_bas() {
        let mut m = Discret::new(cart(66, 16, 32));
        m.cpu_write(0x8000, 0x21);
        assert_eq!(m.cpu_read(0x8000), Some(8));
        assert_eq!(m.ppu_read(0x0000), 8);
    }

    #[test]
    fn bnrom_et_nina001() {
        let mut b = Discret::new(cart(34, 16, 0));
        b.cpu_write(0x8000, 1);
        assert_eq!(b.cpu_read(0x8000), Some(4));
        let mut n = Discret::new(cart(34, 8, 64));
        n.cpu_write(0x7FFD, 1);
        n.cpu_write(0x7FFE, 3);
        n.cpu_write(0x7FFF, 5);
        assert_eq!(n.cpu_read(0x8000), Some(4));
        assert_eq!(n.ppu_read(0x0000), 12);
        assert_eq!(n.ppu_read(0x1000), 20);
    }
}
