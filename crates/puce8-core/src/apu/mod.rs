//! APU 2A03 : compteurs de longueur, frame counter, $4015 (E30) ; pulses (E31) ; triangle et
//! bruit (E32) ; DMC (E33) ; mixeur, reechantillonnage et filtres (E34).
// wiki: APU

pub mod dmc;
pub mod envelope;
pub mod filters;
pub mod frame_counter;
pub mod length;
pub mod mixer;
pub mod noise;
pub mod pulse;
pub mod resample;
pub mod sweep;
pub mod triangle;

use dmc::Dmc;
use filters::Filters;
use frame_counter::FrameCounter;
use length::LengthCounter;
use mixer::Mixer;
use noise::Noise;
use pulse::Pulse;
use resample::Resampler;
use triangle::Triangle;

/// Taux de sortie par defaut (Hz).
pub const SAMPLE_RATE: u32 = 44_100;

/// APU.
pub struct Apu {
    /// Compteurs de longueur : 0 = pulse 1, 1 = pulse 2, 2 = triangle, 3 = bruit.
    pub lengths: [LengthCounter; 4],
    /// Frame counter (E30b2).
    pub frame: FrameCounter,
    /// Pulses 1 et 2 (E31b2).
    pub pulses: [Pulse; 2],
    /// Triangle (E32a2).
    pub triangle: Triangle,
    /// Bruit (E32b2).
    pub noise: Noise,
    /// DMC (E33a3).
    pub dmc: Dmc,
    /// E34a4 : enregistrer les echantillons (faux par defaut : aucun calcul audio, ex. suite de tests).
    pub record: bool,
    mixer: Mixer,
    resampler: Resampler,
    filters: Filters,
    samples: Vec<f32>,
    /// Cycles CPU depuis la mise sous tension.
    cycle: u64,
    /// E35a1 : derniere valeur ecrite dans $4017 (reecrite au reset).
    last_4017: u8,
    /// $4015 lu : IRQ de trame a effacer au prochain passage sur un cycle get.
    frame_irq_clear: bool,
    /// Cycles avant que le DMC active par $4015 puisse demander sa DMA (0 = aucun delai).
    dmc_start_delay: u8,
    /// Cycles avant que l'arret du DMC demande par $4015 prenne effet (0 = rien en attente).
    dmc_stop_delay: u8,
    /// L'arret vient de prendre effet : la DMC DMA en cours doit etre abandonnee.
    dmc_abandon: bool,
}

impl Default for Apu {
    fn default() -> Self {
        Self::new()
    }
}

/// Canal (0-3) d'un registre $4000-$400F.
fn canal(addr: u16) -> usize {
    usize::from((addr >> 2) & 3)
}

impl Apu {
    /// Jette les echantillons pas encore lus (apres un chargement d'etat).
    pub(crate) fn vider_audio(&mut self) {
        self.samples.clear();
    }

    pub fn new() -> Self {
        Apu {
            lengths: [LengthCounter::default(); 4],
            frame: FrameCounter::new(),
            pulses: [Pulse::new(true), Pulse::new(false)],
            triangle: Triangle::default(),
            noise: Noise::new(),
            dmc: Dmc::new(),
            record: false,
            mixer: Mixer::new(),
            resampler: Resampler::new(SAMPLE_RATE),
            filters: Filters::new(SAMPLE_RATE),
            samples: Vec::new(),
            cycle: 0,
            last_4017: 0,
            frame_irq_clear: false,
            dmc_start_delay: 0,
            dmc_stop_delay: 0,
            dmc_abandon: false,
        }
    }

    /// Un cycle CPU : timers des canaux, puis frame counter.
    pub fn tick(&mut self) {
        self.cycle += 1;
        self.triangle.clock_timer(self.lengths[2].active());
        self.noise.clock_timer();
        self.dmc.clock_timer();
        if self.dmc.take_fantome() {
            self.dmc_stop_delay = 2; // la demande fantome est annulee aussitot
        }
        self.dmc_start_delay = self.dmc_start_delay.saturating_sub(1);
        if self.dmc_stop_delay > 0 {
            self.dmc_stop_delay -= 1;
            if self.dmc_stop_delay == 0 {
                self.dmc.set_enabled(false);
                self.dmc_abandon = true;
            }
        }
        if self.cycle.is_multiple_of(2) {
            for p in &mut self.pulses {
                p.clock_timer(); // les pulses avancent 1 cycle CPU sur 2
            }
        }
        // Effacement demande par la lecture de $4015, AVANT le frame counter : une pose
        // de l'IRQ sur ce meme cycle l'emporte.
        if self.frame_irq_clear && self.cycle.is_multiple_of(2) {
            self.frame.irq = false;
            self.frame_irq_clear = false;
        }
        let ev = self.frame.tick();
        if ev.quarter {
            self.clock_quarter();
        }
        if ev.half {
            self.clock_half();
        }
        if self.record {
            let x = self.mixer.mix(self.outputs());
            if let Some(s) = self.resampler.push(x) {
                self.samples.push(self.filters.process(s));
            }
        }
    }

    /// Taux de sortie (44 100 Hz par defaut, ou celui du peripherique audio) ; reinitialise les filtres.
    pub fn set_sample_rate(&mut self, rate: u32) {
        self.resampler = Resampler::new(rate);
        self.filters = Filters::new(rate);
    }

    /// Deplace les echantillons produits (f32 dans [-1, 1]) a la fin de `out`.
    pub fn drain_samples(&mut self, out: &mut Vec<f32>) {
        out.append(&mut self.samples);
    }

    /// Horloge "quart" : enveloppes et compteur lineaire.
    fn clock_quarter(&mut self) {
        for p in &mut self.pulses {
            p.envelope.clock();
        }
        self.triangle.clock_linear();
        self.noise.envelope.clock();
    }

    /// Horloge "demi" : compteurs de longueur et sweeps.
    fn clock_half(&mut self) {
        for l in &mut self.lengths {
            l.clock();
        }
        for p in &mut self.pulses {
            p.clock_half();
        }
    }

    /// Ecriture CPU en $4000-$4013, $4015, $4017.
    pub fn write_register(&mut self, addr: u16, v: u8) {
        self.write_length(addr, v);
        match addr {
            0x4000..=0x4007 => self.pulses[canal(addr)].write(addr, v),
            0x4008..=0x400B => self.triangle.write(addr, v),
            0x400C..=0x400F => self.noise.write(addr, v),
            0x4010..=0x4013 => self.dmc.write(addr, v),
            0x4015 => self.write_status(v),
            0x4017 => {
                self.last_4017 = v;
                self.frame.write(v, self.cycle.is_multiple_of(2));
            }
            _ => {}
        }
    }

    /// Bits halt et chargement des compteurs de longueur.
    fn write_length(&mut self, addr: u16, v: u8) {
        match addr {
            0x4000 | 0x4004 | 0x400C => self.lengths[canal(addr)].halt = v & 0x20 != 0,
            0x4008 => self.lengths[2].halt = v & 0x80 != 0,
            0x4003 | 0x4007 | 0x400B | 0x400F => self.lengths[canal(addr)].load(v >> 3),
            _ => {}
        }
    }

    /// W $4015 `---D NT21` : active/desactive les canaux ; efface l'IRQ du DMC.
    fn write_status(&mut self, v: u8) {
        for (i, l) in self.lengths.iter_mut().enumerate() {
            l.set_enabled(v & (1 << i) != 0);
        }
        let demarre = v & 0x10 != 0 && self.dmc.remaining == 0;
        if v & 0x10 != 0 {
            self.dmc_stop_delay = 0;
            self.dmc.set_enabled(true);
        } else {
            self.dmc_stop_delay = if self.cycle.is_multiple_of(2) { 4 } else { 3 };
        }
        if demarre {
            // La DMA de demarrage attend 4 ou 3 cycles selon la parite de l'ecriture.
            self.dmc_start_delay = if self.cycle.is_multiple_of(2) { 4 } else { 3 };
        }
        self.dmc.irq = false;
    }

    /// Bits de $4015 `IF-D NT21` : I = IRQ DMC, F = IRQ de trame, D = DMC actif, N/T/2/1 = longueur > 0
    /// (bit 5 = open bus, pose par le bus).
    fn status_bits(&self) -> u8 {
        let longueurs = self
            .lengths
            .iter()
            .enumerate()
            .fold(0u8, |s, (i, l)| s | (u8::from(l.active()) << i));
        longueurs
            | (u8::from(self.dmc.remaining > 0 && self.dmc_stop_delay == 0) << 4)
            | (u8::from(self.frame.irq) << 6)
            | (u8::from(self.dmc.irq) << 7)
    }

    /// R $4015 : la lecture demande l'effacement de l'IRQ de trame, fait au debut du
    /// prochain cycle get (cycle pair).
    pub fn read_status(&mut self) -> u8 {
        let s = self.status_bits();
        self.frame_irq_clear = true;
        s
    }

    /// Lecture de $4015 sans effet de bord.
    pub fn peek_status(&self) -> u8 {
        self.status_bits()
    }

    /// Ligne IRQ de l'APU (niveau) : IRQ de trame ou IRQ du DMC.
    pub fn irq_line(&self) -> bool {
        self.frame.irq_line() || self.dmc.irq
    }

    /// Adresse demandee par le lecteur du DMC (buffer vide), pour la DMC DMA du bus (E33b1).
    pub fn dmc_dma_request(&self) -> Option<u16> {
        if self.dmc_start_delay > 0 {
            return None;
        }
        self.dmc.dma_request()
    }

    /// Vrai une seule fois quand un arret du DMC prend effet.
    pub fn take_dmc_abandon(&mut self) -> bool {
        std::mem::take(&mut self.dmc_abandon)
    }

    /// Octet lu par la DMC DMA.
    pub fn dmc_dma_complete(&mut self, v: u8) {
        self.dmc.dma_complete(v);
    }

    /// Reset a chaud (E35a1) : $4015 = 0, et la derniere valeur de $4017 est reecrite.
    pub fn reset(&mut self) {
        self.write_status(0);
        self.frame.irq = false;
        self.frame
            .write(self.last_4017, self.cycle.is_multiple_of(2));
    }

    /// Sorties apres compteurs de longueur : [pulse 1, pulse 2, triangle, bruit] (0-15), DMC (0-127).
    pub fn outputs(&self) -> [u8; 5] {
        let coupe = |i: usize, v: u8| if self.lengths[i].active() { v } else { 0 };
        [
            coupe(0, self.pulses[0].output()),
            coupe(1, self.pulses[1].output()),
            self.triangle.output(), // longueur a 0 : sequenceur fige (clock_timer), sortie gardee
            coupe(3, self.noise.output()),
            self.dmc.output(),
        ]
    }
}

crate::etat_struct!(Apu { lengths, frame, pulses, triangle, noise, dmc, resampler, filters, cycle, last_4017, frame_irq_clear, dmc_start_delay, dmc_stop_delay, dmc_abandon } hors { record, mixer, samples });

#[cfg(test)]
mod tests {
    use super::*;

    fn ticks(apu: &mut Apu, n: u32) {
        for _ in 0..n {
            apu.tick();
        }
    }

    #[test]
    fn arret_du_dmc_retarde() {
        let mut a = Apu::new();
        a.write_status(0x10);
        a.write_status(0x00);
        assert_eq!(a.peek_status() & 0x10, 0); // $4015 le montre tout de suite
        let mut n = 0;
        while !a.take_dmc_abandon() {
            a.tick();
            n += 1;
        }
        assert!(n == 3 || n == 4);
        assert_eq!(a.dmc.remaining, 0);
    }

    #[test]
    fn registres_longueur() {
        let mut apu = Apu::new();
        apu.write_register(0x4003, 0x08); // ignore : canal desactive
        assert_eq!(apu.peek_status() & 0x0F, 0);
        apu.write_register(0x4015, 0x0F);
        apu.write_register(0x4003, 0x08); // pulse 1 : index 1 -> 254
        apu.write_register(0x400B, 0x08); // triangle
        assert_eq!(apu.lengths[0].counter, 254);
        assert_eq!(apu.peek_status() & 0x0F, 0x05);
        apu.write_register(0x4015, 0x01); // triangle desactive
        assert_eq!(apu.peek_status() & 0x0F, 0x01);
    }

    #[test]
    fn halt_bits() {
        let mut apu = Apu::new();
        apu.write_register(0x4004, 0x20);
        apu.write_register(0x4008, 0x80);
        apu.write_register(0x400C, 0x20);
        assert!(apu.lengths[1].halt && apu.lengths[2].halt && apu.lengths[3].halt);
        assert!(!apu.lengths[0].halt);
        apu.write_register(0x4004, 0x00);
        assert!(!apu.lengths[1].halt);
    }

    // ---------- E30b2 ----------

    #[test]
    fn demi_trame_longueur() {
        let mut apu = Apu::new();
        apu.write_register(0x4015, 0x01);
        apu.write_register(0x4003, 0x08); // 254
        ticks(&mut apu, 29830);
        assert_eq!(apu.lengths[0].counter, 252); // 2 demi-trames
    }

    #[test]
    fn irq_trame() {
        let mut apu = Apu::new();
        ticks(&mut apu, 29828);
        assert!(apu.irq_line());
        apu.write_register(0x4017, 0x40); // I = 1 : efface
        assert!(!apu.irq_line());
    }

    // ---------- E30c1 ----------

    #[test]
    fn lecture_4015_efface() {
        let mut apu = Apu::new();
        ticks(&mut apu, 29840); // apres les 3 cycles ou F est repose
        assert_eq!(apu.peek_status() & 0x40, 0x40);
        assert_eq!(apu.read_status() & 0x40, 0x40);
        ticks(&mut apu, 2); // passage sur un cycle get
        assert_eq!(apu.read_status() & 0x40, 0); // la lecture efface F
        assert!(!apu.irq_line());
    }

    #[test]
    fn effacement_irq_trame_au_cycle_get() {
        // Lecture sur un cycle get (pair) : F reste visible au cycle put suivant.
        let mut apu = Apu::new();
        ticks(&mut apu, 29840);
        assert_eq!(apu.cycle % 2, 0);
        apu.read_status();
        apu.tick(); // put
        assert_eq!(apu.peek_status() & 0x40, 0x40);
        apu.tick(); // get : efface
        assert_eq!(apu.peek_status() & 0x40, 0);
        // Lecture sur un cycle put (impair) : efface des le cycle suivant.
        let mut apu = Apu::new();
        ticks(&mut apu, 29841);
        apu.read_status();
        apu.tick();
        assert_eq!(apu.peek_status() & 0x40, 0);
    }

    // ---------- E31b2 ----------

    #[test]
    fn pulse_via_apu() {
        let mut apu = Apu::new();
        apu.write_register(0x4015, 0x01);
        apu.write_register(0x4000, 0xBF); // duty 50 %, volume constant 15
        apu.write_register(0x4002, 0xFD); // periode 253
        apu.write_register(0x4003, 0x08); // longueur 254
        let mut crete = 0;
        for _ in 0..10_000 {
            apu.tick();
            crete = crete.max(apu.outputs()[0]);
        }
        assert_eq!(crete, 15);
        apu.write_register(0x4015, 0x00); // longueur a 0 : muet
        ticks(&mut apu, 10_000);
        assert_eq!(apu.outputs()[0], 0);
    }

    // ---------- E32a2 ----------

    #[test]
    fn triangle_via_apu() {
        let mut apu = Apu::new();
        apu.write_register(0x4015, 0x04);
        apu.write_register(0x4008, 0xFF); // C = 1, R = 127
        apu.write_register(0x400A, 0x7E); // periode 126
        apu.write_register(0x400B, 0x08); // longueur + rechargement lineaire
        ticks(&mut apu, 8000); // passe un quart de trame : lineaire charge
        let pas = apu.triangle.step;
        ticks(&mut apu, 1000);
        assert_ne!(apu.triangle.step, pas); // le sequenceur avance
    }

    // ---------- E32b2 ----------

    #[test]
    fn bruit_via_apu() {
        let mut apu = Apu::new();
        apu.write_register(0x4015, 0x08);
        apu.write_register(0x400C, 0x3F); // volume constant 15
        apu.write_register(0x400E, 0x00); // periode 4
        apu.write_register(0x400F, 0x08); // longueur
        let mut vus = [false; 16];
        for _ in 0..10_000 {
            apu.tick();
            vus[usize::from(apu.outputs()[3])] = true;
        }
        assert!(vus[0] && vus[15]); // alterne entre 0 et 15
    }

    // ---------- E33a3 ----------

    #[test]
    fn dmc_via_apu() {
        let mut apu = Apu::new();
        apu.write_register(0x4011, 0x40); // niveau 64
        assert_eq!(apu.outputs()[4], 64);
        apu.write_register(0x4010, 0x80); // IRQ activee
        apu.write_register(0x4013, 0x00); // 1 octet
        apu.write_register(0x4015, 0x10);
        assert_eq!(apu.peek_status() & 0x10, 0x10); // D : octets restants
        assert_eq!(apu.dmc_dma_request(), None); // delai apres $4015
        ticks(&mut apu, 4);
        assert_eq!(apu.dmc_dma_request(), Some(0xC000));
        apu.dmc_dma_complete(0xAA);
        assert_eq!(apu.peek_status() & 0x90, 0x80); // plus d'octet, IRQ DMC
        assert!(apu.irq_line());
        apu.write_register(0x4015, 0x00); // efface l'IRQ du DMC
        assert!(!apu.irq_line());
    }

    #[test]
    fn dmc_delai_selon_parite() {
        for (avance, delai) in [(0, 4), (1, 3)] {
            let mut apu = Apu::new();
            ticks(&mut apu, avance);
            apu.write_register(0x4015, 0x10);
            ticks(&mut apu, delai - 1);
            assert_eq!(apu.dmc_dma_request(), None);
            apu.tick();
            assert!(apu.dmc_dma_request().is_some());
        }
    }

    // ---------- E34a4 ----------

    #[test]
    fn frequence_apres_filtres() {
        let mut apu = Apu::new();
        apu.record = true;
        apu.write_register(0x4015, 0x01);
        apu.write_register(0x4000, 0xBF); // duty 50 %, volume constant 15
        apu.write_register(0x4002, 0xFD); // periode 253 : 440,4 Hz
        apu.write_register(0x4003, 0x00); // longueur 10 (halt : ne decompte pas)
        ticks(&mut apu, 1_789_773); // 1 s
        let mut s = Vec::new();
        apu.drain_samples(&mut s);
        assert!((44_099..=44_101).contains(&s.len()), "n = {}", s.len());
        let fin = &s[8_820..]; // on ignore 0,2 s (filtres)
        let passages = fin.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        let f = passages as f64 / (fin.len() as f64 / 44_100.0);
        assert!((f - 440.4).abs() < 4.4, "f = {f}");
    }

    #[test]
    fn pas_d_echantillons_sans_record() {
        let mut apu = Apu::new();
        ticks(&mut apu, 10_000);
        let mut s = Vec::new();
        apu.drain_samples(&mut s);
        assert!(s.is_empty());
    }

    // ---------- E35a1 ----------

    #[test]
    fn reset_reecrit_4017() {
        let mut apu = Apu::new();
        apu.write_register(0x4017, 0xC0); // mode 5 pas, IRQ inhibee
        apu.write_register(0x4015, 0x01);
        apu.write_register(0x4003, 0x08);
        ticks(&mut apu, 10);
        apu.frame.five_step = false; // on simule un etat different
        apu.frame.inhibit = false;
        apu.reset();
        assert!(apu.frame.five_step && apu.frame.inhibit); // $C0 reecrit
        assert_eq!(apu.peek_status() & 0x1F, 0); // $4015 = 0
    }

    #[test]
    fn reset_efface_irq_trame() {
        let mut apu = Apu::new();
        apu.write_register(0x4017, 0x00); // mode 4 pas : IRQ non inhibee
        ticks(&mut apu, 30_000); // IRQ posee (29 828)
        assert!(apu.frame.irq);
        apu.reset();
        assert!(!apu.frame.irq); // effacee au reset malgre $4017 sans bit I
    }
}
