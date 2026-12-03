//! Bus CPU : RAM 2 Ko, miroirs, open bus, stubs PPU/APU (E03b).
// wiki: Open_bus ; wiki: NES_memory_map

use crate::apu::Apu;
use crate::cartridge::{Cartridge, RomError};
use crate::controller::Controller;
use crate::cpu::CpuBus;
use crate::dma::{DmcDma, OamDma, GET_PARITY};
use crate::mapper::{create_mapper, Mapper, Mirroring};
use crate::ppu::Ppu;
use crate::region::{Region, TvSystem};

/// Bus CPU vu par le 6502 : RAM + cartouche + open bus.
pub struct Bus {
    /// $0000-$1FFF (miroir sur les 11 bits bas), 2 Ko.
    pub ram: [u8; 0x800],
    /// Cartouche : PRG-ROM, PRG-RAM, CHR... ($4020-$FFFF).
    pub mapper: Box<dyn Mapper>,
    /// PPU branchee sur $2000-$3FFF.
    pub ppu: Ppu,
    /// Dernier octet lu avec succes ou ecrit (open bus).
    pub open_bus: u8,
    /// Bus de donnees interne du 6502 : suit les acces du CPU, pas ceux des DMA. Une lecture de
    /// $4015 ne modifie que lui et y prend son bit 5.
    bus_interne: u8,
    /// Compteur de cycles CPU (cadence plus tard par Nes::tick).
    pub cpu_cycles: u64,
    /// DMA OAM en cours (E16b) : vole des cycles au CPU apres une ecriture $4014.
    pub dma: OamDma,
    /// DMC DMA (E33b1) : lecture d'un octet d'echantillon, prioritaire sur l'OAM DMA.
    pub dmc_dma: DmcDma,
    /// E33b1 : l'OAM DMA saute un cycle (son get a ete pris par la DMC).
    oam_pause: bool,
    /// Adresse de la lecture CPU suspendue par la DMA (None : pas de relecture).
    pub halted_addr: Option<u16>,
    /// Le cycle precedent a relu un port manette : des lectures contigues ne l'avancent qu'une fois.
    relecture_manette: bool,
    /// Manettes standard $4016/$4017 (E24a2).
    pub controller: Controller,
    /// Valeur ecrite en $4016, pas encore vue par les manettes (attend un cycle get).
    strobe_pending: Option<u8>,
    /// APU $4000-$4017 (E30c1).
    pub apu: Apu,
}

impl Bus {
    pub fn new(mapper: Box<dyn Mapper>) -> Self {
        Bus::build(mapper, Region::Ntsc)
    }

    /// Construit un bus dont le PPU est dans la region `region` (Eopt2d).
    fn build(mapper: Box<dyn Mapper>, region: Region) -> Self {
        Bus {
            ram: [0u8; 0x800],
            mapper,
            ppu: Ppu::with_region(region),
            open_bus: 0,
            bus_interne: 0,
            cpu_cycles: 0,
            dma: OamDma::Idle,
            dmc_dma: DmcDma::Idle,
            oam_pause: false,
            controller: Controller::new(),
            strobe_pending: None,
            halted_addr: None,
            relecture_manette: false,
            apu: Apu::new(),
        }
    }

    /// Vrai si une DMA (DMC ou OAM) prend ce cycle a la place du CPU (E16b + E33b1).
    pub fn dma_halts_cpu(&self, cpu_next_is_read: bool) -> bool {
        let dmc = match self.dmc_dma {
            DmcDma::Idle => false,
            DmcDma::Requested(_) => cpu_next_is_read, // l'arret attend une lecture du CPU
            _ => true,
        };
        let oam = match self.dma {
            OamDma::Idle => false,
            OamDma::Requested(_) => cpu_next_is_read, // l'arret attend une lecture du CPU
            _ => true,
        };
        dmc || oam
    }

    /// Un cycle de DMA (E33b1). La DMC avance d'abord ; si elle prend un get pendant que
    /// l'OAM DMA allait lire, l'OAM saute ce get et le put qui suit (2 cycles par octet DMC).
    pub fn dma_tick(&mut self) {
        let interne = self.bus_interne; // les acces de la DMA ne l'atteignent pas
        self.dma_cycle();
        self.bus_interne = interne;
    }

    fn dma_cycle(&mut self) {
        let dmc_get = matches!(self.dmc_dma, DmcDma::Get(_));
        let oam_acces = !dmc_get
            && !self.oam_pause
            && matches!(self.dma, OamDma::Get { .. } | OamDma::Put { .. });
        if dmc_get || oam_acces {
            self.relecture_manette = false;
        } else {
            self.relire_adresse_cpu(); // arret, factice, alignement
        }
        self.dmc_dma_tick();
        if dmc_get && matches!(self.dma, OamDma::Get { .. }) {
            self.oam_pause = true;
            return;
        }
        if self.oam_pause {
            self.oam_pause = false;
            return;
        }
        self.oam_dma_tick();
    }

    /// Cycle de DMA sans acces propre : le bus relit l'adresse du CPU, avec ses effets de bord.
    fn relire_adresse_cpu(&mut self) {
        let Some(a) = self.halted_addr else { return };
        let manette = a == 0x4016 || a == 0x4017;
        if !(manette && self.relecture_manette) {
            let _ = self.read(a);
        }
        self.relecture_manette = manette;
    }

    /// Lecture par une DMA (get DMC ou OAM) pendant que le CPU est arrete sur $4000-$401F : les
    /// registres APU restent actifs, avec des miroirs tous les $20 octets sur tout l'espace.
    fn conflit_apu(&mut self, a: u16) -> Option<u8> {
        if !matches!(self.halted_addr, Some(0x4000..=0x401F)) {
            return None;
        }
        let externe = a < 0x4000 || (a >= 0x4020 && self.mapper.cpu_peek(a).is_some());
        match a & 0x1F {
            0x15 => {
                let v = (self.open_bus & 0x20) | self.apu.read_status();
                if !externe {
                    self.open_bus = v; // aucune memoire ne repond a cette adresse
                }
                return Some(v);
            }
            r @ (0x16 | 0x17) if !self.relecture_manette => {
                self.open_bus = self.controller.read(usize::from(r & 1), self.open_bus);
            }
            _ => {}
        }
        None
    }

    /// Lecture d'un octet par la DMA : memoire, puis conflit eventuel avec les registres APU.
    /// Sans CPU arrete sur $4000-$401F, ces registres ne repondent pas (open bus).
    fn lecture_dma(&mut self, a: u16) -> u8 {
        if !(0x4000..=0x401F).contains(&a) {
            let _ = self.read(a);
        }
        self.conflit_apu(a).unwrap_or(self.open_bus)
    }

    /// Un cycle de la DMC DMA : arret -> factice -> [alignement] -> get.
    fn dmc_dma_tick(&mut self) {
        let c = self.cpu_cycles;
        self.dmc_dma = match self.dmc_dma {
            DmcDma::Idle => DmcDma::Idle,
            DmcDma::Requested(a) => DmcDma::Dummy(a), // ce cycle = arret
            DmcDma::Dummy(a) => {
                if (c + 1) % 2 == GET_PARITY {
                    DmcDma::Get(a)
                } else {
                    DmcDma::Align(a)
                }
            }
            DmcDma::Align(a) => DmcDma::Get(a),
            DmcDma::Get(a) => {
                let v = self.read(a);
                let _ = self.conflit_apu(a); // le CPU voit le bus apres conflit, le DMC garde l'octet
                self.apu.dmc_dma_complete(v);
                DmcDma::Idle
            }
        };
    }

    /// Demande une DMC DMA si le lecteur du DMC attend un octet (appele a chaque cycle par Nes::tick, E33b2).
    /// Les manettes voient la derniere valeur de $4016 au passage get -> put : tout de suite
    /// pour une ecriture sur un cycle get, a la fin du cycle suivant pour une ecriture sur un put.
    /// Un strobe d'un seul cycle commence sur un cycle put est donc perdu.
    pub fn apply_strobe(&mut self) {
        if self.cpu_cycles % 2 == GET_PARITY {
            if let Some(v) = self.strobe_pending.take() {
                self.controller.write(v);
            }
        }
    }

    pub fn poll_dmc_dma(&mut self) {
        if self.apu.take_dmc_abandon() {
            // Abandon possible seulement avant l'arret ou pendant le premier cycle.
            if matches!(self.dmc_dma, DmcDma::Requested(_) | DmcDma::Dummy(_)) {
                self.dmc_dma = DmcDma::Idle;
            }
        }
        if self.dmc_dma == DmcDma::Idle {
            if let Some(a) = self.apu.dmc_dma_request() {
                self.dmc_dma = DmcDma::Requested(a);
            }
        }
    }

    /// Un cycle de DMA. `c = self.cpu_cycles` est le numero du cycle en cours
    /// (Nes::tick l'incremente APRES). Transitions EXACTES :
    fn oam_dma_tick(&mut self) {
        let c = self.cpu_cycles;
        let is_get = |n: u64| n % 2 == GET_PARITY;
        self.dma = match self.dma {
            OamDma::Idle => OamDma::Idle,
            // Cycle d'arret. SIMPLIFICATION: aucun acces bus (revu en E36).
            OamDma::Requested(p) | OamDma::Halt(p) => {
                if is_get(c + 1) {
                    OamDma::Get { page: p, i: 0 }
                } else {
                    OamDma::Align(p)
                }
            }
            // Cycle d'alignement. SIMPLIFICATION: aucun acces bus (revu en E36).
            OamDma::Align(p) => OamDma::Get { page: p, i: 0 },
            OamDma::Get { page, i } => {
                let v = self.lecture_dma(u16::from(page) << 8 | u16::from(i));
                OamDma::Put { page, i, v }
            }
            OamDma::Put { page, i, v } => {
                // $2004 : oam[oam_addr] = v ; oam_addr += 1
                self.open_bus = v; // la valeur ecrite reste sur le bus
                self.ppu.cpu_write_register(4, v, self.mapper.as_mut());
                if i == 0xFF {
                    OamDma::Idle
                } else {
                    OamDma::Get { page, i: i + 1 }
                }
            }
        };
    }

    /// Construit un bus a partir d'une cartouche (E13b) ; le PPU prend la region de l'en-tete (Eopt2d).
    pub fn with_ppu(cart: Cartridge) -> Result<Self, RomError> {
        let tv = cart.tv_system; // Copie avant create_mapper consomme la cartouche
        Bus::with_ppu_region(cart, tv.region())
    }

    /// Construit un bus a partir d'une cartouche en forcant la region du PPU (Eopt2e).
    pub fn with_ppu_region(cart: Cartridge, region: Region) -> Result<Self, RomError> {
        let mapper = create_mapper(cart)?;
        Ok(Bus::build(mapper, region))
    }

    /// Helper de test : NROM synthetique (mapper 0) dont la PRG-ROM est `prg`.
    pub fn for_test_with_prg(prg: &[u8]) -> Bus {
        let cart = Cartridge {
            mapper_id: 0,
            submapper: 0,
            prg_rom: prg.to_vec(),
            chr_rom: Vec::new(),
            chr_ram_size: 8 * 1024,
            prg_ram_size: 8 * 1024,
            mirroring: Mirroring::Horizontal,
            has_battery: false,
            is_nes2: false,
            tv_system: TvSystem::Inconnu,
        };
        let mapper = create_mapper(cart).expect("mapper 0 (NROM) est toujours supporte");
        Bus::new(mapper)
    }
}

impl CpuBus for Bus {
    fn read(&mut self, addr: u16) -> u8 {
        let value = self.lire(addr);
        self.bus_interne = value;
        value
    }

    fn write(&mut self, addr: u16, value: u8) {
        self.bus_interne = value;
        self.ecrire(addr, value);
    }

    fn peek(&self, addr: u16) -> u8 {
        self.voir(addr)
    }

    fn nmi_line(&self) -> bool {
        self.ppu.nmi_line()
    }

    fn irq_line(&self) -> bool {
        self.mapper.irq_pending() || self.apu.irq_line() // E28b1 + E30c1
    }
}

impl Bus {
    /// Lecture avec effets sur le bus externe.
    fn lire(&mut self, addr: u16) -> u8 {
        match addr {
            // $0000-$1FFF : RAM 2 Ko, miroir sur les 11 bits bas.
            0x0000..=0x1FFF => {
                let value = self.ram[usize::from(addr & 0x07FF)];
                self.open_bus = value; // l'open bus prend chaque octet lu avec succes
                value
            }
            // $2000-$3FFF : PPU (miroir sur les 11 bits bas).
            0x2000..=0x3FFF => {
                let value = self.ppu.cpu_read_register(addr & 7, self.mapper.as_mut());
                self.open_bus = value;
                value
            }
            // E30c1 : etat APU ; bit 5 = open bus ; cette lecture ne modifie pas l'open bus.
            0x4015 => (self.bus_interne & 0x20) | self.apu.read_status(),
            // E24a2 : manettes ; bits 5-7 = open bus, puis l'octet lu devient l'open bus.
            0x4016 | 0x4017 => {
                let value = self.controller.read(usize::from(addr & 1), self.open_bus);
                self.open_bus = value;
                value
            }
            // $4000-$401F : APU (stubs).
            0x4000..=0x401F => self.open_bus,
            // $4020-$FFFF : cartouche.
            _ => match self.mapper.cpu_read(addr) {
                Some(value) => {
                    self.open_bus = value;
                    value
                }
                None => self.open_bus,
            },
        }
    }

    fn ecrire(&mut self, addr: u16, value: u8) {
        match addr {
            0x0000..=0x1FFF => {
                self.ram[usize::from(addr & 0x07FF)] = value;
                self.open_bus = value; // l'open bus prend chaque octet ecrit
            }
            // $2000-$3FFF : PPU (miroir sur les 11 bits bas).
            0x2000..=0x3FFF => {
                self.ppu
                    .cpu_write_register(addr & 7, value, self.mapper.as_mut());
                self.open_bus = value;
            }
            // $4014 : demande de DMA OAM (E16b) ; la derniere ecriture gagne.
            0x4014 => {
                self.dma.request_oam(value);
                self.open_bus = value;
            }
            // E24a2 : strobe des deux manettes ($4017 en ecriture = APU, plus tard).
            0x4016 => {
                self.strobe_pending = Some(value);
                self.apply_strobe();
                self.open_bus = value;
            }
            // E30c1 : registres APU ($4014 = DMA et $4016 = manettes sont traites au-dessus).
            0x4000..=0x4013 | 0x4015 | 0x4017 => {
                self.apu.write_register(addr, value);
                self.open_bus = value;
            }
            // $4000-$401F : APU (stubs).
            0x4000..=0x401F => {
                self.open_bus = value;
            }
            _ => {
                self.mapper.cpu_write(addr, value);
                self.open_bus = value;
            }
        }
    }

    fn voir(&self, addr: u16) -> u8 {
        // Meme decodage que `read`, sans toucher l'open bus.
        match addr {
            0x0000..=0x1FFF => self.ram[usize::from(addr & 0x07FF)],
            // $2000-$3FFF : PPU (miroir sur les 11 bits bas).
            0x2000..=0x3FFF => self.ppu.cpu_peek_register(addr & 7),
            0x4015 => (self.bus_interne & 0x20) | self.apu.peek_status(),
            0x4016 | 0x4017 => self.controller.peek(usize::from(addr & 1), self.open_bus),
            // $4000-$401F : APU (stubs).
            0x4000..=0x401F => self.open_bus,
            _ => self.mapper.cpu_peek(addr).unwrap_or(self.open_bus),
        }
    }
}

crate::etat_struct!(Bus { ram, mapper, ppu, open_bus, bus_interne, cpu_cycles, dma, dmc_dma, oam_pause, halted_addr, relecture_manette, controller, strobe_pending, apu } hors {  });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmc_dma_abandonnee_seulement_au_premier_cycle() {
        for (avant, apres) in [
            (DmcDma::Requested(0xC000), DmcDma::Idle),
            (DmcDma::Dummy(0xC000), DmcDma::Idle),
            (DmcDma::Align(0xC000), DmcDma::Align(0xC000)),
            (DmcDma::Get(0xC000), DmcDma::Get(0xC000)),
        ] {
            let mut bus = Bus::for_test_with_prg(&[0xA9]);
            bus.write(0x4015, 0x00);
            for _ in 0..4 {
                bus.apu.tick();
            }
            bus.dmc_dma = avant;
            bus.poll_dmc_dma();
            assert_eq!(bus.dmc_dma, apres);
        }
    }

    #[test]
    fn ram_miroirs() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        bus.write(0x0001, 0x55);
        assert_eq!(bus.read(0x0801), 0x55);
        assert_eq!(bus.read(0x1001), 0x55);
        assert_eq!(bus.read(0x1801), 0x55);
    }

    #[test]
    fn ram_miroir_ecriture() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        bus.write(0x1FFF, 0xAB);
        assert_eq!(bus.ram[0x7FF], 0xAB);
    }

    #[test]
    fn lecture_prg() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        assert_eq!(bus.read(0x8000), 0xA9);
    }

    #[test]
    fn open_bus_stub_io() {
        let mut bus = Bus::for_test_with_prg(&[0x33]);
        assert_eq!(bus.read(0x8000), 0x33); // PRG[0] -> open bus
        assert_eq!(bus.read(0x4018), 0x33); // stub IO -> open bus
    }

    #[test]
    fn open_bus_apres_ecriture() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        bus.write(0x0000, 0x77);
        assert_eq!(bus.read(0x5000), 0x77); // rien de branche -> open bus
    }

    // ---------- Eopt2d : le PPU prend la region de l'en-tete de la cartouche ----------

    /// ROM iNES minimale (1 bank PRG) dont on force l'octet 9 bit 0 = PAL.
    fn rom_ines_pal() -> Vec<u8> {
        let mut rom = vec![b'N', b'E', b'S', 0x1A, 0x01, 0x00, 0x00, 0x00]; // octets 0-7 propres
        rom.extend_from_slice(&[0; 8]); // octets 8-15 propres
        rom[9] = 0x01; // iNES : PAL (octet 9 bit 0)
        rom.extend(vec![0xEA; 16384]); // PRG-ROM remplie de NOP
        rom
    }

    #[test]
    fn with_ppu_region_pal() {
        let cart = Cartridge::from_bytes(&rom_ines_pal()).unwrap();
        assert_eq!(cart.tv_system, TvSystem::Pal);
        let bus = Bus::with_ppu(cart).unwrap();
        assert_eq!(bus.ppu.pre_render_line, 311); // PPU en region PAL
    }

    #[test]
    fn with_ppu_region_ntsc() {
        let mut rom = vec![b'N', b'E', b'S', 0x1A, 0x01, 0x00, 0x00, 0x00]; // iNES propre : pas de flag PAL
        rom.extend_from_slice(&[0; 8]);
        rom.extend(vec![0xEA; 16384]);
        let cart = Cartridge::from_bytes(&rom).unwrap();
        assert_ne!(cart.tv_system, TvSystem::Pal);
        let bus = Bus::with_ppu(cart).unwrap();
        assert_eq!(bus.ppu.pre_render_line, 261); // PPU en region NTSC (defaut)
    }

    /// Strobe d'un seul cycle (1 puis 0) commence au cycle `debut` ; renvoie le 1er bit lu
    /// avec le bouton A enfonce (1 = manette chargee, 0 = strobe perdu).
    fn strobe_un_cycle(debut: u64) -> u8 {
        let mut bus = Bus::for_test_with_prg(&[0xEA]);
        bus.controller.set_buttons(0, 0x01);
        for cycle in debut..debut + 3 {
            bus.cpu_cycles = cycle;
            if cycle < debut + 2 {
                bus.write(0x4016, u8::from(cycle == debut));
            }
            bus.apply_strobe();
        }
        bus.read(0x4016) & 1
    }

    #[test]
    fn strobe_un_cycle_depuis_un_get() {
        assert_eq!(strobe_un_cycle(0), 1);
    }

    #[test]
    fn strobe_un_cycle_depuis_un_put_perdu() {
        assert_eq!(strobe_un_cycle(1), 0);
    }

    #[test]
    fn peek_sans_effet() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        assert_eq!(bus.read(0x8000), 0xA9); // open_bus = 0xA9
        for i in 0..10u16 {
            let _ = bus.peek(0x8000 + i);
        }
        assert_eq!(bus.open_bus, 0xA9);
    }

    /// Fait courir la DMA jusqu'a son retour a l'etat Idle ; renvoie le nombre de cycles.
    fn run_dma(bus: &mut Bus) -> u64 {
        let start = bus.cpu_cycles;
        while bus.dma_halts_cpu(true) {
            bus.dma_tick();
            bus.cpu_cycles += 1;
        }
        bus.cpu_cycles - start
    }

    #[test]
    fn dma_copie() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        for i in 0..=255u8 {
            bus.ram[0x200 + usize::from(i)] = i; // page $02 : ram[$0200+i] = i
        }
        bus.write(0x4014, 0x02);
        run_dma(&mut bus);
        for i in 0..=255usize {
            assert_eq!(bus.ppu.oam[i], i as u8);
        }
    }

    #[test]
    fn dma_oam_addr() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        bus.write(0x2003, 0x10); // oam_addr = $10
        for i in 0..=255u8 {
            bus.ram[0x200 + usize::from(i)] = i;
        }
        bus.write(0x4014, 0x02);
        run_dma(&mut bus);
        for i in 0..=255usize {
            assert_eq!(bus.ppu.oam[(0x10 + i) & 0xFF], i as u8);
        }
        assert_eq!(bus.ppu.regs.oam_addr, 0x10); // 256 increments = tour complet
    }

    #[test]
    fn dma_derniere_page() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        bus.write(0x4014, 0x02);
        bus.write(0x4014, 0x03); // la derniere ecriture gagne
        assert_eq!(bus.dma, OamDma::Requested(0x03));
    }

    #[test]
    fn dma_attend_lecture_bus() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        bus.write(0x4014, 2);
        assert!(!bus.dma_halts_cpu(false)); // pas de lecture CPU -> la DMA ne prend pas le cycle
        assert!(bus.dma_halts_cpu(true)); // lecture CPU -> la DMA prend le cycle
    }

    #[test]
    fn dma_relit_l_adresse_du_cpu() {
        let mut bus = Bus::for_test_with_prg(&[0xEA]);
        bus.apu.write_register(0x4017, 0x00);
        for _ in 0..30000 {
            bus.apu.tick(); // pose le drapeau d'IRQ de trame
        }
        bus.dmc_dma = DmcDma::Requested(0xC000);
        bus.halted_addr = Some(0x4015);
        bus.dma_tick(); // cycle d'arret : relit 4015
        for _ in 0..2 {
            bus.apu.tick();
        }
        assert_eq!(bus.peek(0x4015) & 0x40, 0);
    }

    #[test]
    fn dma_oam_sans_registres_apu() {
        let mut bus = Bus::for_test_with_prg(&[0xEA]);
        bus.open_bus = 0x5A;
        bus.dma.request_oam(0x40);
        while bus.dma_halts_cpu(true) {
            bus.dma_tick();
        }
        assert_eq!(bus.ppu.oam[0x15], 0x5A); // pas de lecture de 4015
    }

    #[test]
    fn dmc_conflit_avec_la_manette() {
        let mut bus = Bus::for_test_with_prg(&[0xF6; 0x4000]);
        bus.dmc_dma = DmcDma::Get(0xC016);
        bus.halted_addr = Some(0x4000);
        bus.dma_tick();
        // Bits hauts : octet de l'echantillon ($F6) ; bits bas : manette 1 (0, rien d'appuye).
        assert_eq!(bus.open_bus & 0xE1, 0xE0);
    }

    #[test]
    fn dma_ne_touche_pas_le_bus_interne() {
        let mut bus = Bus::for_test_with_prg(&[0xFF; 0x4000]);
        bus.write(0x0000, 0x00); // bus interne : bit 5 a 0
        bus.dmc_dma = DmcDma::Get(0xC000); // l'echantillon $FF passe sur le bus externe
        bus.dma_tick();
        assert_eq!(bus.open_bus, 0xFF);
        assert_eq!(bus.read(0x4015) & 0x20, 0);
    }

    #[test]
    fn dma_parite() {
        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        for i in 0..=255u8 {
            bus.ram[0x200 + usize::from(i)] = i;
        }
        bus.cpu_cycles = 11; // cycle impair (put) : pas d'alignement -> 513
        bus.write(0x4014, 0x02);
        assert_eq!(run_dma(&mut bus), 513);

        let mut bus = Bus::for_test_with_prg(&[0xA9]);
        for i in 0..=255u8 {
            bus.ram[0x200 + usize::from(i)] = i;
        }
        bus.cpu_cycles = 10; // cycle pair (get) : alignement -> 514
        bus.write(0x4014, 0x02);
        assert_eq!(run_dma(&mut bus), 514);
    }

    #[test]
    fn bus_apu_4015_efface() {
        let mut bus = Bus::for_test_with_prg(&[0xEA]);
        bus.apu.frame.irq = true;
        assert!(bus.irq_line());
        assert_eq!(bus.peek(0x4015) & 0x40, 0x40); // peek : sans effet
        assert_eq!(bus.read(0x4015) & 0x40, 0x40);
        bus.apu.tick();
        bus.apu.tick(); // passage sur un cycle get
        assert_eq!(bus.read(0x4015) & 0x40, 0); // la lecture efface F
        assert!(!bus.irq_line());
    }

    #[test]
    fn bus_apu_bits_longueur() {
        let mut bus = Bus::for_test_with_prg(&[0xEA]);
        bus.write(0x4015, 0x0F);
        bus.write(0x4003, 0x08); // pulse 1 : longueur 254
        bus.write(0x400F, 0x08); // bruit
        assert_eq!(bus.read(0x4015) & 0x0F, 0x09);
        bus.write(0x4015, 0x00);
        assert_eq!(bus.read(0x4015) & 0x0F, 0);
    }

    // ---------- E33b1 : DMC DMA ----------

    /// DMC active ($C000, 17 octets), buffer vide : une DMC DMA est demandee.
    fn dmc_demande(bus: &mut Bus) {
        bus.write(0x4013, 0x01); // 17 octets
        bus.write(0x4015, 0x10); // DMC active : lecteur redemarre
        for _ in 0..4 {
            bus.apu.tick(); // delai de demarrage
        }
        bus.poll_dmc_dma();
    }

    #[test]
    fn dmc_dma_seule() {
        // Depart sur un cycle get (pair) : 3 cycles ; sur un cycle put (impair) : 4 cycles.
        for (depart, attendu) in [(10u64, 3u64), (11, 4)] {
            let mut bus = Bus::for_test_with_prg(&[0xA9]);
            bus.cpu_cycles = depart;
            dmc_demande(&mut bus);
            assert_eq!(bus.dmc_dma, DmcDma::Requested(0xC000));
            assert_eq!(run_dma(&mut bus), attendu);
            assert!(bus.apu.dmc.buffer.is_some());
            assert_eq!(bus.apu.dmc.remaining, 16);
            bus.poll_dmc_dma();
            assert_eq!(bus.dmc_dma, DmcDma::Idle); // buffer plein : pas de nouvelle demande
        }
    }

    #[test]
    fn dmc_pendant_oam() {
        let prepare = |dmc: bool| {
            let mut bus = Bus::for_test_with_prg(&[0xA9]);
            for i in 0..=255u8 {
                bus.ram[0x200 + usize::from(i)] = i;
            }
            bus.cpu_cycles = 10;
            bus.write(0x4014, 0x02);
            if dmc {
                dmc_demande(&mut bus);
            }
            bus
        };
        let base = run_dma(&mut prepare(false));
        let mut bus = prepare(true);
        let n = run_dma(&mut bus);
        for i in 0..=255usize {
            assert_eq!(bus.ppu.oam[i], i as u8); // copie OAM correcte
        }
        assert_eq!(n, base + 2); // le get pris par la DMC coute 2 cycles a l'OAM
        assert!(bus.apu.dmc.buffer.is_some());
    }
}
