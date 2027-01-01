//! The simulated MCU: an STM32 with a classic UNO header, one Qwiic I²C
//! temperature sensor, A/B/stage slots, and the same rules a real one has —
//! claims are re-checked at boot, a fault halts, and nothing recovers without
//! a reset.
//!
//! One rule stands in for a class of firmware bugs that compile cleanly and
//! only fail on the board: reconfiguring a pin that is already in PWM mode
//! to digital (or the reverse) inside one sketch is a *driver fault* that
//! halts the MCU. It exists so the watchdog and the rollback have something
//! real to catch in the simulator; on hardware the same slot is filled by
//! real faults.

use qroom_core::board::{BoardProfile, Level, Mcu, PinFn, Source};
use qroom_core::cap::Cap;
use qroom_core::json::Json;

use crate::bridge::{Bridge, HalError, Hash, McuInfo, McuState, PinMode, PinState, Slot, Stimulus};
use crate::sketch::{Act, Image, InputKind};

fn idx(slot: Slot) -> usize {
    match slot {
        Slot::A => 0,
        Slot::B => 1,
        Slot::Stage => 2,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Device {
    pub(crate) bus: u8,
    pub(crate) addr: u8,
    pub(crate) temp_c: f64,
    /// Resolution of the register: a TC74-style sensor reports 0.25 °C steps.
    pub(crate) quantum: f64,
}

/// A simulated MCU, built from a board profile.
#[derive(Debug, Clone)]
pub struct SimBridge {
    mcu: Mcu,
    pins: Vec<PinState>,
    devices: Vec<Device>,
    slots: [Option<Image>; 3],
    running: Option<Image>,
    prev: Vec<f64>,
    active: Option<Slot>,
    previous: Option<Slot>,
    state: McuState,
    tick: u64,
    ms: u32,
    faults: u32,
    last_fault: Option<String>,
}

impl SimBridge {
    /// The MCU of `board`, with a temperature sensor at `bus 1` address
    /// `0x48` if it has that bus.
    pub fn new(board: &BoardProfile) -> SimBridge {
        let mcu = board.mcu.clone().unwrap_or_else(|| Mcu {
            name: "none".into(),
            core: "none".into(),
            mhz: 0,
            flash_kb: 0,
            ram_kb: 0,
            rtos: "none".into(),
            pins: vec![],
            buses: vec![],
        });
        Self::with_mcu(mcu)
    }

    /// The simulator with a specific pin map — use it to compile against one
    /// profile and boot on another, which is what a stale or hallucinated
    /// board profile looks like in practice.
    pub fn with_mcu(mcu: Mcu) -> SimBridge {
        let pins = mcu.pins.iter().map(|p| PinState::new(&p.id)).collect();
        let devices = if mcu.bus(Cap::I2c, 1).is_some() {
            vec![Device {
                bus: 1,
                addr: 0x48,
                temp_c: 21.0,
                quantum: 0.25,
            }]
        } else {
            vec![]
        };
        SimBridge {
            mcu,
            pins,
            devices,
            slots: [None, None, None],
            running: None,
            prev: Vec::new(),
            active: None,
            previous: None,
            state: McuState::Booting,
            tick: 0,
            ms: 0,
            faults: 0,
            last_fault: None,
        }
    }

    /// Make the simulated sensor at `bus`/`addr` read `c` °C.
    pub fn set_sensor(&mut self, bus: u8, addr: u8, c: f64) -> Result<(), HalError> {
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.bus == bus && d.addr == addr)
            .ok_or(HalError::NoDevice { bus, addr })?;
        if !c.is_finite() {
            return Err(HalError::Io(format!("temperature {c} is not a number")));
        }
        d.temp_c = c;
        Ok(())
    }

    /// Stop the MCU as if a fault hit, without changing any pin.
    pub fn inject_halt(&mut self, reason: &str) {
        self.halt(reason);
    }

    /// Replace the simulated I²C devices with these. Used by sim profiles:
    /// a quiet sensor in the profile stays absent here — that absence is
    /// the missing-heartbeat shape, decided by the data, not by a test hook.
    pub(crate) fn set_devices(&mut self, devices: Vec<Device>) {
        self.devices = devices;
    }

    /// Whether the running sketch (if any) has claimed `pin`.
    fn owned(&self, pin: &str) -> bool {
        match &self.running {
            Some(img) => {
                let c = img.claims();
                c.inputs.iter().any(|p| p == pin)
                    || c.outputs.iter().any(|p| p == pin)
                    || c.pwm.iter().any(|p| p == pin)
            }
            None => false,
        }
    }

    fn pin_index(&self, pin: &str) -> Result<usize, HalError> {
        self.mcu
            .pins
            .iter()
            .position(|p| p.id == pin)
            .ok_or_else(|| HalError::NoSuchPin(pin.to_string()))
    }

    fn require_fn(&self, pin: &str, want: PinFn) -> Result<usize, HalError> {
        let i = self.pin_index(pin)?;
        let p = &self.mcu.pins[i];
        if p.funcs.contains(&want) {
            Ok(i)
        } else {
            Err(HalError::BadMode {
                pin: pin.to_string(),
                want: want.name(),
                have: p
                    .funcs
                    .iter()
                    .map(|f| f.name())
                    .collect::<Vec<_>>()
                    .join("/"),
            })
        }
    }

    fn halt(&mut self, reason: &str) {
        self.state = McuState::Halted;
        self.faults += 1;
        self.last_fault = Some(reason.to_string());
    }

    fn check_claims(&self, img: &Image) -> Result<(), HalError> {
        let c = img.claims();
        for (pin, want) in c
            .inputs
            .iter()
            .map(|p| (p, PinFn::DigitalIn))
            .chain(c.outputs.iter().map(|p| (p, PinFn::DigitalOut)))
            .chain(c.pwm.iter().map(|p| (p, PinFn::Pwm)))
        {
            match self.mcu.pin(pin) {
                None => {
                    return Err(HalError::Claim {
                        pin: pin.clone(),
                        reason: format!(
                            "{} has no such pin; the sketch was compiled against a different board",
                            self.mcu.name
                        ),
                    })
                }
                Some(p) if p.funcs.contains(&want) => {}
                Some(p) => {
                    return Err(HalError::Claim {
                        pin: pin.clone(),
                        reason: format!(
                        "it is only {} here; the sketch was compiled against a different pin map",
                        p.funcs
                            .iter()
                            .map(|f| f.name())
                            .collect::<Vec<_>>()
                            .join("/")
                    ),
                    })
                }
            }
        }
        for (kind, unit) in &c.buses {
            if self.mcu.bus(*kind, *unit).is_none() {
                return Err(HalError::Claim {
                    pin: format!("{kind} bus {unit}"),
                    reason: "the MCU has no such bus".into(),
                });
            }
        }
        Ok(())
    }

    /// The register value of the simulated sensor, in sensor counts.
    fn raw_sensor(&self, bus: u8, addr: u8) -> Result<f64, HalError> {
        if self.state != McuState::Running {
            return Err(HalError::McuDown(
                self.last_fault
                    .clone()
                    .unwrap_or_else(|| "not booted".into()),
            ));
        }
        // A TC74-style sensor reports 0.25 °C steps: 21 °C reads as 84.
        let d = self
            .devices
            .iter()
            .find(|d| d.bus == bus && d.addr == addr)
            .ok_or(HalError::NoDevice { bus, addr })?;
        Ok((d.temp_c / d.quantum).round())
    }

    fn read_input(&self, kind: &InputKind) -> Result<f64, HalError> {
        match kind {
            InputKind::Digital { pin } => {
                let i = self.pin_index(pin)?;
                Ok(if self.pins[i].level.unwrap_or(Level::Low).read() {
                    1.0
                } else {
                    0.0
                })
            }
            InputKind::I2c {
                bus,
                addr,
                scale,
                offset,
            } => self.raw_sensor(*bus, *addr).map(|raw| raw * scale + offset),
        }
    }

    fn apply(&mut self, act: &Act) -> Result<(), String> {
        match act {
            Act::Set { pin, level } => {
                let i = self.pin_index(pin).map_err(|e| e.to_string())?;
                if self.pins[i].mode == PinMode::Pwm {
                    return Err(format!(
                        "peripheral mode conflict on {pin}: pwm output in use"
                    ));
                }
                self.pins[i].mode = PinMode::Output;
                self.pins[i].level = Some(*level);
                self.pins[i].duty = None;
                Ok(())
            }
            Act::Pwm { pin, duty } => {
                let i = self.pin_index(pin).map_err(|e| e.to_string())?;
                if self.pins[i].mode == PinMode::Output {
                    return Err(format!(
                        "peripheral mode conflict on {pin}: digital output in use"
                    ));
                }
                self.pins[i].mode = PinMode::Pwm;
                self.pins[i].level = None;
                self.pins[i].duty = Some(*duty);
                Ok(())
            }
        }
    }

    /// One tick: read, evaluate, act. Returns the pins whose driven state changed.
    fn tick_once(&mut self) -> Result<Vec<PinState>, String> {
        let img = self.running.clone().ok_or("no image")?;
        let mut now = Vec::with_capacity(img.table().inputs.len());
        for input in &img.table().inputs {
            // A failed read holds the previous value, as a missing sensor does.
            now.push(
                self.read_input(&input.kind)
                    .unwrap_or_else(|_| self.prev[now.len()]),
            );
        }
        let acts = img.table().evaluate(&mut self.prev, &now);
        let before = self.pins.clone();
        for act in &acts {
            self.apply(act)?;
        }
        Ok(self
            .pins
            .iter()
            .zip(before.iter())
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a.clone())
            .collect())
    }
}

impl Bridge for SimBridge {
    fn info(&self) -> McuInfo {
        McuInfo {
            state: self.state,
            active: self.active,
            previous: self.previous,
            tick: self.tick,
            image: self.running.as_ref().map(Image::digest),
            owned_pins: self.running.as_ref().map_or(0, |i| {
                let c = i.claims();
                c.inputs.len() + c.outputs.len() + c.pwm.len()
            }),
            faults: self.faults,
            last_fault: self.last_fault.clone(),
            pins: self.pins.clone(),
        }
    }

    fn write(&mut self, pin: &str, level: Level) -> Result<(), HalError> {
        let i = self.require_fn(pin, PinFn::DigitalOut)?;
        if self.owned(pin) {
            return Err(HalError::Busy(format!(
                "{pin} is owned by the sketch in slot {}; the page never fights the sketch",
                self.active.unwrap_or(Slot::Stage)
            )));
        }
        if self.pins[i].mode == PinMode::Input {
            return Err(HalError::BadMode {
                pin: pin.to_string(),
                want: "be driven",
                have: "input".into(),
            });
        }
        self.pins[i].mode = PinMode::Output;
        self.pins[i].level = Some(level);
        self.pins[i].duty = None;
        Ok(())
    }

    fn pwm(&mut self, pin: &str, duty: u8) -> Result<(), HalError> {
        let i = self.require_fn(pin, PinFn::Pwm)?;
        if self.owned(pin) {
            return Err(HalError::Busy(format!(
                "{pin} is owned by the sketch in slot {}",
                self.active.unwrap_or(Slot::Stage)
            )));
        }
        if self.pins[i].mode == PinMode::Input {
            return Err(HalError::BadMode {
                pin: pin.to_string(),
                want: "be driven",
                have: "input".into(),
            });
        }
        self.pins[i].mode = PinMode::Pwm;
        self.pins[i].level = None;
        self.pins[i].duty = Some(duty);
        Ok(())
    }

    fn read(&self, pin: &str) -> Result<PinState, HalError> {
        let i = self.pin_index(pin)?;
        Ok(self.pins[i].clone())
    }

    fn sensor(&mut self, bus: u8, addr: u8) -> Result<f64, HalError> {
        self.raw_sensor(bus, addr)
    }

    fn flash(&mut self, slot: Slot, image: Image) -> Result<(), HalError> {
        if self.state == McuState::Running && Some(slot) == self.active {
            return Err(HalError::Busy(format!(
                "slot {slot} is running; write the stage slot"
            )));
        }
        self.slots[idx(slot)] = Some(image);
        Ok(())
    }

    fn boot(&mut self, slot: Slot) -> Result<(), HalError> {
        let img = self.slots[idx(slot)]
            .clone()
            .ok_or_else(|| HalError::Io(format!("slot {slot} is empty")))?;
        self.check_claims(&img)?;
        let owned: Vec<String> = self
            .mcu
            .pins
            .iter()
            .filter(|d| self.owned(&d.id))
            .map(|d| d.id.clone())
            .collect();
        for id in owned {
            let i = self.pin_index(&id)?;
            self.pins[i] = PinState::new(&id);
        }
        for pin in &img.claims().inputs {
            let i = self.pin_index(pin)?;
            self.pins[i].mode = PinMode::Input;
            if self.pins[i].level.is_none() {
                self.pins[i].level = Some(Level::Low);
            }
        }
        self.prev = vec![0.0; img.table().inputs.len()];
        self.tick = 0;
        self.ms = 0;
        self.last_fault = None;
        self.running = Some(img);
        if self.active != Some(slot) {
            self.previous = self.active;
        }
        self.active = Some(slot);
        self.state = McuState::Running;
        Ok(())
    }

    fn recover(&mut self, slot: Slot) -> Result<(), HalError> {
        self.state = McuState::Booting;
        self.boot(slot)
    }

    fn idle(&mut self) -> Result<(), HalError> {
        let owned: Vec<String> = self
            .mcu
            .pins
            .iter()
            .filter(|d| self.owned(&d.id))
            .map(|d| d.id.clone())
            .collect();
        for id in owned {
            let i = self.pin_index(&id)?;
            self.pins[i] = PinState::new(&id);
        }
        self.running = None;
        self.active = None;
        self.previous = None;
        self.tick = 0;
        self.ms = 0;
        self.last_fault = None;
        self.state = McuState::Running;
        Ok(())
    }

    fn stimulate(&mut self, stim: Stimulus) -> Result<(), HalError> {
        match stim {
            Stimulus::Pin { pin, level } => {
                let i = self.require_fn(&pin, PinFn::DigitalIn)?;
                self.pins[i].mode = PinMode::Input;
                self.pins[i].level = Some(level);
                Ok(())
            }
            Stimulus::Sensor { bus, addr, c } => self.set_sensor(bus, addr, c),
        }
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn advance(&mut self, ms: u32) -> Vec<PinState> {
        if self.state != McuState::Running || self.running.is_none() {
            return Vec::new();
        }
        let tick_ms = self.running.as_ref().map_or(50, |i| i.table().tick_ms);
        self.ms += ms;
        let mut changed = Vec::new();
        while self.ms >= tick_ms {
            self.ms -= tick_ms;
            self.tick += 1;
            match self.tick_once() {
                Ok(c) => changed.extend(c),
                Err(fault) => {
                    self.halt(&format!("tick {}: {fault}", self.tick));
                    break;
                }
            }
        }
        changed
    }
}

/// The board the simulator is: a prior with RAM and storage filled in and
/// `source = sim`, so a manifest can be fitted against it.
pub fn sim_board(model: &str, ram_mb: u32, storage_mb: u32) -> BoardProfile {
    let mut p = qroom_core::board::prior(model).unwrap_or_else(|| BoardProfile::unknown("aarch64"));
    p.source = Source::Sim;
    p.ram_mb = Some(ram_mb);
    p.storage_mb = Some(storage_mb);
    p.unverified = vec![format!(
        "simulated: {ram_mb} MB RAM and {storage_mb} MB storage are declared, not measured"
    )];
    p
}

/// The simulator's extra eyes, for tests and the supervisor.
impl SimBridge {
    /// The MCU as simulated.
    pub fn mcu(&self) -> &Mcu {
        &self.mcu
    }

    /// Whether the MCU is running a sketch.
    pub fn is_running(&self) -> bool {
        self.state == McuState::Running
    }

    /// The MCU's state.
    pub fn state(&self) -> McuState {
        self.state
    }

    /// The last fault, if any.
    pub fn last_fault(&self) -> Option<String> {
        self.last_fault.clone()
    }

    /// The MCU's self-description as JSON.
    pub fn snapshot(&self) -> Json {
        Bridge::info(self).to_json()
    }

    /// Number of faults since the simulator was built.
    pub fn fault_count(&self) -> u32 {
        self.faults
    }

    /// The digest held in slot `s`, if any.
    pub fn slot_digest(&self, s: Slot) -> Option<Hash> {
        self.slots[idx(s)].as_ref().map(Image::digest)
    }

    /// Change the pin map of a running simulator's board profile and return it.
    pub fn board_with_pins(&self, model: &str) -> BoardProfile {
        let mut b = sim_board(model, 2048, 16384);
        b.mcu = Some(self.mcu.clone());
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sketch::compile;
    use qroom_core::board::PinFn;
    use qroom_core::codec::hex_encode;

    fn sketch(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    fn board() -> BoardProfile {
        sim_board("uno-q", 2048, 16384)
    }

    fn button_led() -> Json {
        sketch(
            r#"{"name":"button-led","tick_ms":20,"inputs":[{"name":"btn","digital":{"pin":"D2"}}],
               "rules":[{"id":"on","when":{"input":"btn","op":"==","value":1},"then":[{"set":{"pin":"LED","level":"high"}}],"else":[{"set":{"pin":"LED","level":"low"}}]}]}"#,
        )
    }

    fn stage_and_boot(mcu: &mut SimBridge, s: &Json) -> Hash {
        let img = compile(s, &board()).unwrap();
        let h = img.digest();
        mcu.flash(Slot::Stage, img).unwrap();
        mcu.boot(Slot::Stage).unwrap();
        h
    }

    #[test]
    fn a_sketch_runs_tick_by_tick() {
        let mut mcu = SimBridge::new(&board());
        let h = stage_and_boot(&mut mcu, &button_led());
        let info = mcu.info();
        assert_eq!(info.state, McuState::Running);
        assert_eq!((info.active, info.previous), (Some(Slot::Stage), None));
        assert_eq!(info.image, Some(h));
        assert_eq!(info.owned_pins, 2);
        assert_eq!(mcu.slot_digest(Slot::Stage), Some(h));
        // 20 ms ticks: nothing happens before the first tick.
        assert!(mcu.advance(19).is_empty());
        assert_eq!(mcu.info().tick, 0);
        let changed = mcu.advance(1);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].id, "LED");
        assert_eq!(
            (changed[0].mode, changed[0].level, changed[0].duty),
            (PinMode::Output, Some(Level::Low), None)
        );
        // Press the button; the next tick drives the LED high.
        mcu.stimulate(Stimulus::Pin {
            pin: "D2".into(),
            level: Level::High,
        })
        .unwrap();
        let changed = mcu.advance(20);
        assert_eq!(
            (changed[0].id.as_str(), changed[0].level),
            ("LED", Some(Level::High))
        );
        // Held: no change.
        assert!(mcu.advance(100).is_empty());
        assert_eq!(mcu.info().tick, 7);
        mcu.stimulate(Stimulus::Pin {
            pin: "D2".into(),
            level: Level::Low,
        })
        .unwrap();
        assert_eq!(mcu.advance(20)[0].level, Some(Level::Low));
        assert_eq!(
            mcu.read("LED").unwrap().to_json().to_string(),
            r#"{"pin":"LED","mode":"output","level":"low"}"#
        );
        assert_eq!(mcu.read("D2").unwrap().mode, PinMode::Input);
        assert!(mcu.snapshot().to_string().contains("\"state\":\"running\""));
        assert_eq!(mcu.mcu().pins.len(), 21);
        assert!(mcu.mcu().pin("D9").unwrap().funcs.contains(&PinFn::Pwm));
    }

    #[test]
    fn a_sensor_drives_pwm() {
        let mut mcu = SimBridge::new(&board());
        stage_and_boot(
            &mut mcu,
            &sketch(
                r#"{"name":"fan","tick_ms":10,"inputs":[{"name":"t","i2c":{"bus":1,"addr":72,"scale":0.25}}],
                   "rules":[{"id":"hot","when":{"input":"t","op":">","value":30},"then":[{"pwm":{"pin":"D9","duty":200}}],"else":[{"pwm":{"pin":"D9","duty":0}}]}]}"#,
            ),
        );
        assert_eq!(mcu.sensor(1, 72).unwrap(), 84.0); // 21 °C at 0.25 °C steps
        mcu.advance(10);
        assert_eq!(
            (
                mcu.read("D9").unwrap().mode,
                mcu.read("D9").unwrap().level,
                mcu.read("D9").unwrap().duty
            ),
            (PinMode::Pwm, None, Some(0))
        );
        mcu.stimulate(Stimulus::Sensor {
            bus: 1,
            addr: 72,
            c: 31.5,
        })
        .unwrap();
        assert_eq!(mcu.sensor(1, 72).unwrap(), 126.0);
        {
            let p = &mcu.advance(10)[0];
            assert_eq!((p.mode, p.level, p.duty), (PinMode::Pwm, None, Some(200)));
        }
        assert!(mcu.advance(10).is_empty());
        assert_eq!(
            mcu.sensor(1, 73),
            Err(HalError::NoDevice { bus: 1, addr: 73 })
        );
    }

    #[test]
    fn a_mode_conflict_halts_and_only_a_reset_recovers() {
        let mut mcu = SimBridge::new(&board());
        // LED pin is output-only, so D9 (output + PWM) is the pin that can be misused.
        stage_and_boot(
            &mut mcu,
            &sketch(
                r#"{"name":"bug","tick_ms":10,"inputs":[{"name":"b","digital":{"pin":"D2"}}],"rules":[
                   {"id":"s","when":{"input":"b","op":"<","value":0.5},"then":[{"set":{"pin":"D9","level":"high"}},{"pwm":{"pin":"D9","duty":9}}]}]}"#,
            ),
        );
        let changed = mcu.advance(10);
        assert_eq!(changed, vec![]);
        assert_eq!(mcu.state(), McuState::Halted);
        assert!(mcu
            .last_fault()
            .unwrap()
            .contains("peripheral mode conflict on D9"));
        // Outputs hold their last driven state; nothing else moves.
        assert_eq!(
            (
                mcu.read("D9").unwrap().mode,
                mcu.read("D9").unwrap().level,
                mcu.read("D9").unwrap().duty
            ),
            (PinMode::Output, Some(Level::High), None)
        );
        assert!(mcu.advance(1000).is_empty());
        assert_eq!(mcu.info().tick, 1);
        assert_eq!(
            mcu.sensor(1, 72),
            Err(HalError::McuDown(
                "tick 1: peripheral mode conflict on D9: digital output in use".into()
            ))
        );
        assert_eq!(mcu.fault_count(), 1);
        // A reset boots the slot again — and the same bug faults again, which is the point.
        mcu.recover(Slot::Stage).unwrap();
        assert_eq!(mcu.state(), McuState::Running);
        assert_eq!(mcu.info().tick, 0);
        assert!(mcu.last_fault().is_none());
        assert!(mcu.advance(5).is_empty());
        mcu.advance(5);
        assert_eq!(mcu.state(), McuState::Halted);
        assert_eq!(mcu.fault_count(), 2);
    }

    #[test]
    fn a_stale_profile_is_refused_at_boot_not_after() {
        let mut stale = board();
        // The agent believed D4 can do PWM.
        stale.mcu.as_mut().unwrap().pins[4].funcs.push(PinFn::Pwm);
        let img = compile(&sketch(r#"{"name":"x","inputs":[{"name":"b","digital":{"pin":"D2"}}],"rules":[{"id":"r","when":{"input":"b","op":"<","value":0.5},"then":[{"pwm":{"pin":"D4","duty":9}}]}]}"#), &stale).unwrap();
        let mut mcu = SimBridge::new(&board());
        assert_eq!(mcu.state(), McuState::Booting);
        mcu.flash(Slot::Stage, img).unwrap();
        let e = mcu.boot(Slot::Stage).unwrap_err();
        assert_eq!(e, HalError::Claim { pin: "D4".into(), reason: "it is only digital_in/digital_out here; the sketch was compiled against a different pin map".into() });
        assert_eq!(e.to_string(), "image claim on D4 refused: it is only digital_in/digital_out here; the sketch was compiled against a different pin map");
        assert_eq!(mcu.state(), McuState::Booting);
        assert_eq!(mcu.info().active, None);
        assert_eq!(mcu.info().faults, 0);
        // A bus claim is checked too.
        let mut no_bus = board();
        no_bus.mcu.as_mut().unwrap().buses.clear();
        let img = compile(&sketch(r#"{"name":"x","inputs":[{"name":"t","i2c":{"bus":1,"addr":72}}],"rules":[{"id":"r","when":{"input":"t","op":">","value":0},"then":[{"set":{"pin":"LED","level":"high"}}]}]}"#), &board()).unwrap();
        let mut mcu = SimBridge::new(&no_bus);
        mcu.flash(Slot::Stage, img).unwrap();
        assert_eq!(
            mcu.boot(Slot::Stage).unwrap_err(),
            HalError::Claim {
                pin: "i2c bus 1".into(),
                reason: "the MCU has no such bus".into()
            }
        );
    }

    #[test]
    fn the_page_never_fights_the_sketch() {
        let mut mcu = SimBridge::new(&board());
        stage_and_boot(&mut mcu, &button_led());
        assert_eq!(
            mcu.write("LED", Level::High),
            Err(HalError::Busy(
                "LED is owned by the sketch in slot stage; the page never fights the sketch".into()
            ))
        );
        assert_eq!(
            mcu.write("D2", Level::High).unwrap_err(),
            HalError::Busy(
                "D2 is owned by the sketch in slot stage; the page never fights the sketch".into()
            )
        );
        mcu.write("D5", Level::High).unwrap();
        assert_eq!(mcu.read("D5").unwrap().level, Some(Level::High));
        mcu.pwm("D6", 128).unwrap();
        assert_eq!(mcu.read("D6").unwrap().duty, Some(128));
        assert_eq!(
            mcu.pwm("D4", 1).unwrap_err(),
            HalError::BadMode {
                pin: "D4".into(),
                want: "pwm",
                have: "digital_in/digital_out".into()
            }
        );
        assert_eq!(
            mcu.write("A0", Level::High).unwrap_err(),
            HalError::BadMode {
                pin: "A0".into(),
                want: "digital_out",
                have: "analog_in/digital_in".into()
            }
        );
        assert_eq!(
            mcu.write("D99", Level::High).unwrap_err(),
            HalError::NoSuchPin("D99".into())
        );
        assert_eq!(
            mcu.read("nope").unwrap_err(),
            HalError::NoSuchPin("nope".into())
        );
        assert_eq!(
            HalError::Busy("x".into()).to_json().to_string(),
            r#"{"code":"busy","message":"busy: x"}"#
        );
        assert_eq!(HalError::McuDown("y".into()).code(), "mcu_down");
    }

    #[test]
    fn the_running_and_fallback_slots_are_protected() {
        let mut mcu = SimBridge::new(&board());
        let img = compile(&button_led(), &board()).unwrap();
        assert_eq!(
            mcu.boot(Slot::A).unwrap_err(),
            HalError::Io("slot a is empty".into())
        );
        mcu.flash(Slot::Stage, img.clone()).unwrap();
        mcu.boot(Slot::Stage).unwrap();
        assert_eq!(
            mcu.flash(Slot::Stage, img.clone()).unwrap_err(),
            HalError::Busy("slot stage is running; write the stage slot".into())
        );
        mcu.flash(Slot::A, img.clone()).unwrap();
        mcu.boot(Slot::A).unwrap();
        assert_eq!(
            (mcu.info().active, mcu.info().previous),
            (Some(Slot::A), Some(Slot::Stage))
        );
        // The inactive bootable slot is where a promotion lands, so it is writable.
        mcu.flash(Slot::Stage, img.clone()).unwrap();
        mcu.flash(Slot::B, img.clone()).unwrap();
        // Rebooting the active slot keeps the fallback where it was.
        mcu.recover(Slot::A).unwrap();
        assert_eq!(
            (mcu.info().active, mcu.info().previous),
            (Some(Slot::A), Some(Slot::Stage))
        );
        assert_eq!(
            mcu.board_with_pins("uno-q")
                .mcu
                .as_ref()
                .unwrap()
                .pins
                .len(),
            21
        );
    }

    #[test]
    fn stimuli_are_checked_and_a_missing_sensor_does_not_crash() {
        let mut mcu = SimBridge::new(&board());
        assert_eq!(
            mcu.stimulate(Stimulus::Pin {
                pin: "D99".into(),
                level: Level::High
            }),
            Err(HalError::NoSuchPin("D99".into()))
        );
        assert_eq!(
            mcu.stimulate(Stimulus::Sensor {
                bus: 2,
                addr: 72,
                c: 1.0
            }),
            Err(HalError::NoDevice { bus: 2, addr: 72 })
        );
        stage_and_boot(
            &mut mcu,
            &sketch(
                r#"{"name":"x","tick_ms":10,"inputs":[{"name":"t","i2c":{"bus":1,"addr":73}}],"rules":[{"id":"r","when":{"input":"t","op":">","value":0},"then":[{"set":{"pin":"LED","level":"high"}}]}]}"#,
            ),
        );
        mcu.advance(30);
        assert_eq!(mcu.info().tick, 3);
        assert_eq!(mcu.read("LED").unwrap().mode, PinMode::Unconfigured);
        assert_eq!(
            mcu.read("LED").unwrap().level,
            None,
            "a held (stale) reading of 0 is not > 0, so the rule never fires"
        );
        assert!(mcu
            .stimulate(Stimulus::Sensor {
                bus: 1,
                addr: 72,
                c: f64::NAN
            })
            .is_err());
        mcu.inject_halt("injected");
        assert_eq!(mcu.state(), McuState::Halted);
        assert_eq!(mcu.last_fault().as_deref(), Some("injected"));
        assert!(mcu.advance(100).is_empty());
        assert_eq!(hex_encode(&[0; 32]).len(), 64);
    }

    #[test]
    fn sim_board_is_a_board_with_sizes() {
        let b = sim_board("uno-q", 4096, 32768);
        assert_eq!(
            (b.source, b.model.as_str(), b.ram_mb, b.storage_mb),
            (Source::Sim, "uno-q", Some(4096), Some(32768))
        );
        assert!(b.unverified[0].contains("simulated"));
        let u = sim_board("nope", 1, 1);
        assert_eq!(u.model, "unknown");
        assert_eq!(u.ram_mb, Some(1));
        assert!(SimBridge::new(&u).mcu().pins.is_empty());
        assert!(SimBridge::new(&u)
            .snapshot()
            .to_string()
            .contains("\"state\":\"booting\""));
    }

    #[test]
    fn idle_stops_the_sketch_and_the_mcu_stays_alive() {
        let mut mcu = SimBridge::new(&board());
        stage_and_boot(&mut mcu, &button_led());
        mcu.advance(20);
        assert_eq!(mcu.info().owned_pins, 2);
        assert_eq!(
            mcu.write("D2", Level::High).unwrap_err(),
            HalError::Busy(
                "D2 is owned by the sketch in slot stage; the page never fights the sketch".into()
            )
        );
        mcu.idle().unwrap();
        let info = mcu.info();
        assert_eq!(
            info.state,
            McuState::Running,
            "the MCU is alive, only the sketch is gone"
        );
        assert_eq!(
            (
                info.image,
                info.active,
                info.previous,
                info.tick,
                info.owned_pins
            ),
            (None, None, None, 0, 0)
        );
        assert!(mcu.last_fault().is_none());
        assert_eq!(
            mcu.read("D2").unwrap().mode,
            PinMode::Unconfigured,
            "claimed pins return to their reset state"
        );
        mcu.write("D2", Level::High).unwrap();
        assert!(
            mcu.advance(1_000).is_empty(),
            "an idle MCU does not tick — and does not fault"
        );
        assert_eq!(mcu.state(), McuState::Running);
        mcu.inject_halt("injected");
        mcu.idle().unwrap();
        assert_eq!(mcu.state(), McuState::Running, "idle also clears a halt");
    }
}
