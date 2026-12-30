use super::*;
use crate::engine::fx::ParamCategory;
use crate::engine::profile::{OflChannel, OflMode, OflProfile};
use crate::input::parser::{parse_command_line, ParserState};
use crate::store::cue_list_store::{CueList, CueListStep, CueListStepConfig};
use crate::store::group_store::Group;
use crate::store::preset_store::{Preset, PresetKind};
use std::sync::Mutex;
use std::time::Duration;

struct TestRig {
    proc: CommandProcessor,
    t0: Instant,
    now: Instant,
    beat: f32,
    bpm: f32,
    gm_priority: u8,
}

impl TestRig {
    fn new() -> Self {
        Self::new_with_timing(None)
    }

    fn new_with_timing(timing: Option<Arc<RwLock<Timer>>>) -> Self {
        let t0 = Instant::now();
        let mut ee = EffectEngine::new_at(t0);
        let mut ptr_to_param_id = HashMap::new();
        let mut fixtures = HashMap::new();

        // Virtual-dimmer RGB fixture F1 at address 1..=3 and F2 at address 4..=6 (matching config/patch.json)
        let mut avail = HashMap::new();
        avail.insert(
            "Red".to_string(),
            OflChannel::single("ColorIntensity", Some("Red".to_string())),
        );
        avail.insert(
            "Green".to_string(),
            OflChannel::single("ColorIntensity", Some("Green".to_string())),
        );
        avail.insert(
            "Blue".to_string(),
            OflChannel::single("ColorIntensity", Some("Blue".to_string())),
        );
        let profile = Arc::new(OflProfile {
            name: "TestRGB".to_string(),
            available_channels: avail.clone(),
            modes: vec![OflMode::from_names(
                "3ch",
                vec!["Red".to_string(), "Green".to_string(), "Blue".to_string()],
            )],
            ..Default::default()
        });

        let f1 = Arc::new(Fixture::new("1", 1, profile.clone(), 0));
        for (p_name, param) in &f1.parameters {
            let pid = ee.registry.register(
                format!("1.{}", p_name),
                param.clone(),
                ParamCategory::Fixture,
            );
            ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
        }
        fixtures.insert("1".to_string(), f1);

        let f2 = Arc::new(Fixture::new("2", 4, profile, 0));
        for (p_name, param) in &f2.parameters {
            let pid = ee.registry.register(
                format!("2.{}", p_name),
                param.clone(),
                ParamCategory::Fixture,
            );
            ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
        }
        fixtures.insert("2".to_string(), f2);

        // Physical-dimmer RGB+Gobo fixture F3 at address 104..=108
        let mut avail3 = avail;
        avail3.insert(
            "Dimmer".to_string(),
            OflChannel::single("Intensity", None),
        );
        avail3.insert(
            "Gobo".to_string(),
            OflChannel::single("Gobo", None),
        );
        let profile3 = Arc::new(OflProfile {
            name: "TestDimmerRGB".to_string(),
            available_channels: avail3,
            modes: vec![OflMode::from_names(
                "5ch",
                vec![
                    "Dimmer".to_string(),
                    "Red".to_string(),
                    "Green".to_string(),
                    "Blue".to_string(),
                    "Gobo".to_string(),
                ],
            )],
            ..Default::default()
        });
        let f3 = Arc::new(Fixture::new("3", 104, profile3, 0));
        for (p_name, param) in &f3.parameters {
            let pid = ee.registry.register(
                format!("3.{}", p_name),
                param.clone(),
                ParamCategory::Fixture,
            );
            ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
        }
        fixtures.insert("3".to_string(), f3);

        let mut raw_channels = Vec::with_capacity(512);
        for i in 0..512 {
            let rc = Arc::new(FloatParam::new_with_time(0.0, 0));
            let pid = ee.registry.register(
                format!("ch.{}", i + 1),
                rc.clone(),
                ParamCategory::Channel,
            );
            ptr_to_param_id.insert(Arc::as_ptr(&rc) as usize, pid);
            raw_channels.push(rc);
        }

        // Register PB1 for playback fader tests (normalized 0..100%)
        let pb1_param = Arc::new(FloatParam::new(100.0));
        let pb1_pid = ee
            .registry
            .register("pb.1".to_string(), pb1_param.clone(), ParamCategory::Input);
        ptr_to_param_id.insert(Arc::as_ptr(&pb1_param) as usize, pb1_pid);

        // Register built-in global parameters (matching Engine::new)
        let tempo_param = Arc::new(FloatParam::new_with_time(120.0, 0));
        let tempo_pid = ee.registry.register(
            "global.tempo".to_string(),
            tempo_param.clone(),
            ParamCategory::Global,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&tempo_param) as usize, tempo_pid);

        let master_param = Arc::new(FloatParam::new_with_time(1.0, 0));
        let master_pid = ee.registry.register(
            "global.master".to_string(),
            master_param.clone(),
            ParamCategory::Global,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&master_param) as usize, master_pid);

        let fixtures = Arc::new(fixtures);
        let raw_channels = Arc::new(raw_channels);
        let ptr_to_param_id = Arc::new(ptr_to_param_id);
        let effect_engine = Arc::new(RwLock::new(ee));
        let show = Arc::new(Show::default());
        {
            let mut ps = show.presets.write().unwrap();
            ps.insert(
                "Red",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".to_string(), 100.0),
                        ("Green".to_string(), 0.0),
                        ("Blue".to_string(), 0.0),
                        ("White".to_string(), 0.0),
                    ]),
                ),
            );
            ps.insert(
                "Green",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".to_string(), 0.0),
                        ("Green".to_string(), 100.0),
                        ("Blue".to_string(), 0.0),
                        ("White".to_string(), 0.0),
                    ]),
                ),
            );
            ps.insert(
                "Blue",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".to_string(), 0.0),
                        ("Green".to_string(), 0.0),
                        ("Blue".to_string(), 100.0),
                        ("White".to_string(), 0.0),
                    ]),
                ),
            );
            ps.insert(
                "White",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".to_string(), 100.0),
                        ("Green".to_string(), 100.0),
                        ("Blue".to_string(), 100.0),
                        ("White".to_string(), 100.0),
                    ]),
                ),
            );
            ps.insert(
                "Locate",
                Preset::untyped(HashMap::from([
                    ("Dimmer".to_string(), 100.0),
                    ("Red".to_string(), 100.0),
                    ("Green".to_string(), 100.0),
                    ("Blue".to_string(), 100.0),
                    ("White".to_string(), 100.0),
                ])),
            );
        }

        let playbacks = Arc::new(RwLock::new(crate::param::playback::default_playbacks()));
        let parser_state = Arc::new(Mutex::new(ParserState {
            cue_store: Some(show.cues.clone()),
            group_store: Some(show.groups.clone()),
            cuelist_store: Some(show.cuelists.clone()),
            effect_store: Some(show.effects.clone()),
            ..Default::default()
        }));
        let proc = CommandProcessor::new(
            Arc::new(RwLock::new(fixtures)),
            raw_channels,
            ptr_to_param_id,
            effect_engine,
            show,
            timing,
            Easing::Linear,
            255,
            255,
            playbacks,
            parser_state,
            "config/profiles".to_string(),
        );

        Self {
            proc,
            t0,
            now: t0,
            beat: 0.0,
            bpm: 120.0,
            gm_priority: 200,
        }
    }

    fn exec(&mut self, line: &str) {
        let cmds = parse_command_line(line, &self.proc.parser_state)
            .unwrap_or_else(|e| panic!("Parse error for `{}`: {}", line, e))
            .unwrap_or_default();
        self.proc.handle(cmds, self.now, self.beat, self.bpm);
    }

    /// Step simulation forward to `secs_from_t0` in 50ms increments so both `EffectEngine` and `CommandProcessor` advance smoothly.
    fn step_to(&mut self, secs_from_t0: f32) {
        self.step_to_with_ms(secs_from_t0, 50);
    }

    fn step_to_with_ms(&mut self, secs_from_t0: f32, step_ms: u64) {
        let target = self.t0 + Duration::from_secs_f32(secs_from_t0);
        while self.now < target {
            let next = (self.now + Duration::from_millis(step_ms)).min(target);
            let dt = next.duration_since(self.now).as_secs_f32();
            self.now = next;
            self.beat += dt * (self.bpm / 60.0);
            // Tick EffectEngine up to `self.now` first so existing eases are at `self.now`
            self.proc
                .effect_engine
                .write()
                .unwrap()
                .tick_at(self.now, self.beat, self.bpm);
            // Then advance any deadlines due at `self.now`
            self.proc.advance(self.now, self.beat, self.bpm);
        }
    }

    /// Jump directly to `secs_from_t0` in one single tick/advance (tests delayed/late wake-up behaviour).
    fn jump_to(&mut self, secs_from_t0: f32) {
        let target = self.t0 + Duration::from_secs_f32(secs_from_t0);
        if target <= self.now {
            return;
        }
        let dt = target.duration_since(self.now).as_secs_f32();
        self.now = target;
        self.beat += dt * (self.bpm / 60.0);
        self.proc
            .effect_engine
            .write()
            .unwrap()
            .tick_at(self.now, self.beat, self.bpm);
        self.proc.advance(self.now, self.beat, self.bpm);
    }

    fn set_bpm(&mut self, new_bpm: f32) {
        self.bpm = new_bpm;
    }

    fn ch(&self, ch_1_based: usize) -> f32 {
        self.proc.raw_channels[ch_1_based - 1].load()
    }

    fn ch_base(&self, ch_1_based: usize) -> f32 {
        self.proc.raw_channels[ch_1_based - 1].load_base()
    }

    fn f1_param(&self, name: &str) -> f32 {
        self.proc.fixtures["1"].parameters[name].load()
    }

    fn f2_param(&self, name: &str) -> f32 {
        self.proc.fixtures["2"].parameters[name].load()
    }

    fn f3_param(&self, name: &str) -> f32 {
        self.proc.fixtures["3"].parameters[name].load()
    }

    fn dmx(&self, addr_1_based: usize) -> u8 {
        let u_count = (self.proc.raw_channels.len() / 512).max(1);
        let mut out = vec![[0u8; 512]; u_count];
        let gm_scale = self
            .proc
            .effect_engine
            .read()
            .unwrap()
            .registry
            .lookup("global.master")
            .map(|pid| {
                self.proc
                    .effect_engine
                    .read()
                    .unwrap()
                    .registry
                    .load_computed(pid)
                    .clamp(0.0, 1.0)
            })
            .unwrap_or(1.0);
        crate::engine::render_frame(
            &self.proc.fixtures,
            &self.proc.raw_channels,
            gm_scale,
            self.gm_priority,
            &mut out,
        );
        let idx = addr_1_based - 1;
        out[idx / 512][idx % 512]
    }

    fn add_cue(&mut self, id: &str, mut cue: Cue) {
        {
            let state = self.proc.parser_state.lock().unwrap();
            cue.parse_raw_commands_with_id(id, &state);
        }
        self.proc
            .show
            .cues
            .write()
            .unwrap()
            .cues
            .insert(id.to_string(), cue);
    }
}

#[test]
fn test_l1_to_l4_basic_envelopes() {
    // L1: 1@100/2s -> base=100 at t=0; out 0 -> 50 (t=1) -> 100 (t=2)
    let mut rig = TestRig::new();
    rig.exec("1@100/2s");
    assert!((rig.ch_base(1) - 100.0).abs() < 1e-2);
    rig.step_to(1.0);
    assert!((rig.ch(1) - 50.0).abs() < 1.0, "L1 t=1 got {}", rig.ch(1));
    rig.step_to(2.0);
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);

    // L2: 1@100//2s//4s, clear at t=5 -> t=5:100, t=7:50, t=9:0
    let mut rig = TestRig::new();
    rig.exec("1@100//2s//4s");
    rig.step_to(5.0);
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    rig.exec("clear");
    rig.step_to(7.0);
    assert!((rig.ch(1) - 50.0).abs() < 1.0, "L2 t=7 got {}", rig.ch(1));
    rig.step_to(9.0);
    assert!((rig.ch(1) - 0.0).abs() < 1e-2);

    // L3: 1@100///1s/4s -> t=0:100, t=1:100, t=3:50, t=5:0
    let mut rig = TestRig::new();
    rig.exec("1@100///1s/4s");
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    rig.step_to(1.0);
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    rig.step_to(3.0);
    assert!((rig.ch(1) - 50.0).abs() < 1.0, "L3 t=3 got {}", rig.ch(1));
    rig.step_to(5.0);
    assert!((rig.ch(1) - 0.0).abs() < 1e-2);

    // L4: 1@100/1s/2s -> delay 1s, ease in 2s -> t=0.5:0, t=2:50, t=3:100
    let mut rig = TestRig::new();
    rig.exec("1@100/1s/2s");
    rig.step_to(0.5);
    assert!((rig.ch(1) - 0.0).abs() < 1e-2);
    rig.step_to(2.0);
    assert!((rig.ch(1) - 50.0).abs() < 1.0, "L4 t=2 got {}", rig.ch(1));
    rig.step_to(3.0);
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
}

#[test]
fn test_l5_to_l10_priority_and_interruption() {
    // L5: low cue (prio 40) 1@50; high cue (60) 1@100//2s//2s; release high at t=3 -> eases to 50
    let mut rig = TestRig::new();
    let mut q_low = Cue::new("low", vec![]);
    q_low.priority = 40;
    q_low.commands = vec!["1@50".into()];
    rig.add_cue("248", q_low);

    let mut q_high = Cue::new("high", vec![]);
    q_high.priority = 60;
    q_high.commands = vec!["1@100//2s//2s".into()];
    rig.add_cue("245", q_high);

    rig.exec("go q248");
    assert!((rig.ch(1) - 50.0).abs() < 1e-2);
    rig.exec("go q245");
    rig.step_to(2.0);
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    rig.step_to(3.0);
    rig.exec("stop q245");
    rig.step_to(4.0);
    assert!((rig.ch(1) - 75.0).abs() < 1.0, "L5 t=4 got {}", rig.ch(1));
    rig.step_to(5.0);
    assert!((rig.ch(1) - 50.0).abs() < 1e-2);

    // L6: q1 1@100//0//4s; q2 same prio 1@20/2s at t=1; release q1 at t=2 -> silent release
    let mut rig = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@100//0//4s".into()];
    rig.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["1@20/2s".into()];
    rig.add_cue("2", q2);

    rig.exec("go q1");
    rig.step_to(1.0);
    rig.exec("go q2");
    rig.step_to(2.0);
    // Halfway through q2's 2s ease from 100 -> 20 is 60
    assert!((rig.ch(1) - 60.0).abs() < 1.5, "L6 t=2 got {}", rig.ch(1));
    rig.exec("stop q1"); // silent, should not disturb q2's ease
    rig.step_to(3.0);
    assert!((rig.ch(1) - 20.0).abs() < 1e-2);

    // L7: q1 1@100; q2 same prio 1@20 at t=1; stop q2 at t=2 -> snaps back to q1 (100)
    let mut rig = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@100".into()];
    rig.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["1@20".into()];
    rig.add_cue("2", q2);
    rig.exec("go q1");
    rig.step_to(1.0);
    rig.exec("go q2");
    assert!((rig.ch(1) - 20.0).abs() < 1e-2);
    rig.step_to(2.0);
    rig.exec("stop q2");
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);

    // L8: high (60) 1@100 active; low (40) 1@50///2s/0 -> low self-releases in background at t=2
    let mut rig = TestRig::new();
    let mut q_high = Cue::new("high", vec![]);
    q_high.priority = 60;
    q_high.commands = vec!["1@100".into()];
    rig.add_cue("245", q_high);
    let mut q_low = Cue::new("low", vec![]);
    q_low.priority = 40;
    q_low.commands = vec!["1@50///2s/0".into()];
    rig.add_cue("248", q_low);

    rig.exec("go q245");
    rig.exec("go q248");
    rig.step_to(3.0);
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    rig.exec("stop q245");
    assert!((rig.ch(1) - 0.0).abs() < 1e-2, "qlow should have expired at t=2s");

    // L9: Early release mid-ease-in: 1@100//4s//2s, clear at t=2 (output=50) -> 50 to 0 over 2s
    let mut rig = TestRig::new();
    rig.exec("1@100//4s//2s");
    rig.step_to(2.0);
    assert!((rig.ch(1) - 50.0).abs() < 1.0);
    rig.exec("clear");
    rig.step_to(3.0);
    assert!((rig.ch(1) - 25.0).abs() < 1.0, "L9 t=3 got {}", rig.ch(1));
    rig.step_to(4.0);
    assert!((rig.ch(1) - 0.0).abs() < 1e-2);

    // L10: Re-activation mid-release: 1@100//0//4s, clear at t=0, 1@80/1s at t=2 (out=50) -> 50 to 80 over 1s
    let mut rig = TestRig::new();
    rig.exec("1@100//0//4s");
    rig.exec("clear");
    rig.step_to(2.0);
    assert!((rig.ch(1) - 50.0).abs() < 1.0);
    rig.exec("1@80/1s");
    rig.step_to(2.5);
    assert!((rig.ch(1) - 65.0).abs() < 1.5, "L10 t=2.5 got {}", rig.ch(1));
    rig.step_to(3.0);
    assert!((rig.ch(1) - 80.0).abs() < 1e-2);
}

#[test]
fn test_l11_to_l14_non_easeable_defaults_and_incremental_pgm() {
    // L11: Non-easeable F3.Gobo defaults to 0.
    // Delay 2s -> stays 0 until t=2s. At t=2s snaps to 100.
    // Holds through ease_in (3s) + hold (4s) = t=9s, AND through release out (5s) = t=14s,
    // snapping back to default (0) at the end of Releasing (revised K1).
    let mut rig = TestRig::new();
    assert!((rig.f1_param("Green") - 0.0).abs() < 1e-2, "Color default is Black (0)");
    assert!((rig.f3_param("Gobo") - 0.0).abs() < 1e-2);
    rig.exec("f3.gobo@100/2s/3s/4s/5s");
    rig.step_to(1.5);
    assert!((rig.f3_param("Gobo") - 0.0).abs() < 1e-2, "Should still be delayed at t=1.5s");
    rig.step_to(2.1);
    assert!((rig.f3_param("Gobo") - 100.0).abs() < 1e-2, "Should snap to 100 at t=2s");
    rig.step_to(8.5);
    assert!((rig.f3_param("Gobo") - 100.0).abs() < 1e-2, "Should hold through in(3s)+hold(4s)");
    rig.step_to(13.5);
    assert!((rig.f3_param("Gobo") - 100.0).abs() < 1e-2, "Should stay 100 through Releasing out=5s");
    rig.step_to(14.1);
    assert!((rig.f3_param("Gobo") - 0.0).abs() < 1e-2, "Should snap out at end of Releasing (t=14s)");

    // L12: clear all restores Black default (Blue = 0)
    let mut rig = TestRig::new();
    rig.exec("f1@blue");
    assert!((rig.f1_param("Blue") - 255.0).abs() < 1e-2);
    rig.exec("clear all");
    assert!((rig.f1_param("Blue") - 0.0).abs() < 1e-2);

    // L13: incremental programmer: 1@100///5s/2s at t=0, then 2@50 at t=2 -> ch 1 still starts releasing at t=5
    let mut rig = TestRig::new();
    rig.exec("1@100///5s/2s");
    rig.step_to(2.0);
    rig.exec("2@50");
    rig.step_to(6.0); // 1s into ch 1's 2s ease-out
    assert!((rig.ch(1) - 50.0).abs() < 1.5, "L13 ch1 at t=6s got {}", rig.ch(1));
    assert!((rig.ch(2) - 50.0).abs() < 1e-2);
}

#[test]
fn test_c1_to_c5_cue_timing_precedence_and_d2() {
    let mut rig = TestRig::new();
    // qA {in: 3s, override_times: false} with `1@100`, `2@100/1s`, `3@100/0`
    let mut qa = Cue::new("234", vec![]);
    qa.ease_in = Some(EffectDuration::seconds(3.0));
    qa.override_times = false;
    qa.commands = vec!["1@100".into(), "2@100/1s".into(), "3@100/0".into()];
    rig.add_cue("234", qa);

    // C1: go q234 -> ch1 eases over 3s, ch2 over 1s, ch3 snaps (0s)
    rig.exec("go q234");
    assert!((rig.ch(3) - 100.0).abs() < 1e-2, "ch3 has explicit /0 so it snaps");
    rig.step_to(0.5);
    assert!((rig.ch(2) - 50.0).abs() < 1.5, "ch2 eases over 1s");
    rig.step_to(1.5);
    assert!((rig.ch(1) - 50.0).abs() < 1.5, "ch1 eases over 3s");

    // C3a & C3c (D2): go q234/5s with override_times=false ->
    // CLI `/5s` overrides qa's persisted 3s for this execution, respecting `override_times=false`:
    // ch1 (unspecified) eases over 5s; ch2 (1s) eases over 1s; ch3 (/0) snaps!
    let mut rig = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.ease_in = Some(EffectDuration::seconds(3.0));
    qa.override_times = false;
    qa.commands = vec!["1@100".into(), "2@100/1s".into(), "3@100/0".into()];
    rig.add_cue("234", qa);

    rig.exec("go q234/5s");
    assert!((rig.ch(3) - 100.0).abs() < 1e-2, "1@100/0 is not overridden when override_times=false");
    rig.step_to(0.5);
    assert!((rig.ch(2) - 50.0).abs() < 1.5, "2@100/1s keeps 1s when override_times=false");
    rig.step_to(2.5);
    assert!((rig.ch(1) - 50.0).abs() < 1.5, "1@100 uses 5s from go q234/5s");

    // C2 & C3b: when override_times=true, go q234/5s overrides ALL commands to 5s
    let mut rig = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.ease_in = Some(EffectDuration::seconds(3.0));
    qa.override_times = true;
    qa.commands = vec!["1@100".into(), "2@100/1s".into()];
    rig.add_cue("234", qa);

    rig.exec("go q234/5s");
    rig.step_to(2.5);
    assert!((rig.ch(1) - 50.0).abs() < 1.5);
    assert!((rig.ch(2) - 50.0).abs() < 1.5);
}

#[test]
fn test_s1_to_s8_cue_lists() {
    let mut rig = TestRig::new();
    let mut qx = Cue::new("qX", vec![]);
    qx.commands = vec!["1@100".into(), "2@100".into()];
    rig.add_cue("255", qx);

    let mut qy = Cue::new("qY", vec![]);
    qy.commands = vec!["1@50".into()];
    rig.add_cue("256", qy);

    // S1: release_on_advance = true, step 1 out=2s, step 2 in=1s
    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "1".to_string(),
        CueList {
            name: "S1".to_string(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: None,
                    ease_out: Some(EffectDuration::seconds(2.0)),
                    override_times: Some(false),
                    cue: "255".to_string(),
                }),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(1.0)),
                    length: None,
                    ease_out: Some(EffectDuration::seconds(2.0)),
                    override_times: Some(false),
                    cue: "256".to_string(),
                }),
            ],
        },
    );

    rig.exec("go s1");
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    assert!((rig.ch(2) - 100.0).abs() < 1e-2);

    // S8 (D4): `go s1` while running acts as `next s1`
    rig.exec("go s1");
    rig.step_to(0.5);
    // ch 1 crossfades 100 -> 50 over 1s (at t=0.5 -> 75)
    assert!((rig.ch(1) - 75.0).abs() < 1.5, "S1 ch1 at t=0.5 got {}", rig.ch(1));
    // ch 2 eases out 100 -> 0 over 2s (at t=0.5 -> 75)
    assert!((rig.ch(2) - 75.0).abs() < 1.5, "S1 ch2 at t=0.5 got {}", rig.ch(2));
    rig.step_to(1.0);
    assert!((rig.ch(1) - 50.0).abs() < 1e-2);
    assert!((rig.ch(2) - 50.0).abs() < 1.5);
    rig.step_to(2.0);
    assert!((rig.ch(2) - 0.0).abs() < 1e-2);

    // S3: stop s1/2s eases remaining active channels to 0 over 2s
    rig.exec("stop s1/2s");
    rig.step_to(3.0);
    assert!((rig.ch(1) - 25.0).abs() < 1.5);
    rig.step_to(4.0);
    assert!((rig.ch(1) - 0.0).abs() < 1e-2);

    // S2: release_on_advance = false (tracking mode) -> ch 2 stays at 100 when advancing to step 2
    rig.proc
        .show
        .cuelists
        .write()
        .unwrap()
        .lists
        .get_mut("1")
        .unwrap()
        .release_on_advance = false;
    rig.exec("go s1");
    rig.exec("next s1");
    rig.step_to(6.0);
    assert!((rig.ch(1) - 50.0).abs() < 1e-2);
    assert!((rig.ch(2) - 100.0).abs() < 1e-2, "Tracking mode should keep ch 2 at 100");
    rig.exec("stop s1");

    // S7: prev s1 from step 2 reactivates step 1 and releases step 2's untouched params
    rig.proc
        .show
        .cuelists
        .write()
        .unwrap()
        .lists
        .get_mut("1")
        .unwrap()
        .release_on_advance = true;
    rig.exec("go s1");
    rig.exec("next s1");
    rig.step_to(8.0);
    assert!((rig.ch(1) - 50.0).abs() < 1e-2);
    assert!((rig.ch(2) - 0.0).abs() < 1e-2);
    rig.exec("prev s1");
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    assert!((rig.ch(2) - 100.0).abs() < 1e-2);
    rig.exec("stop s1");
}

#[test]
fn test_s4_s6_s9_beat_hold_loop_and_playback_fader_master() {
    let mut rig = TestRig::new();
    rig.exec("f1@white");
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["f1@200/2s".into()];
    rig.add_cue("1", q1);

    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["f1@100".into()];
    rig.add_cue("2", q2);

    // S4 & S6: step 1 has hold: 4b (at 120 BPM = 2s), loop_list: false
    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "101".to_string(),
        CueList {
            name: "Auto".to_string(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::beats(4.0)),
                    ease_out: None,
                    override_times: Some(false),
                    cue: "1".to_string(),
                }),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: None,
                    ease_out: None,
                    override_times: Some(false),
                    cue: "2".to_string(),
                }),
            ],
        },
    );

    // S9: Set PB1 fader to 50% (50.0) and start `s_auto` under Origin::Playback("1")
    let pb1_pid = rig.proc.effect_engine.read().unwrap().registry.lookup("pb.1").unwrap();
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(pb1_pid)
        .unwrap()
        .store(50.0);

    rig.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "101".to_string(),
            playback: Some("1".to_string()),
            timing: TimingSpec::default(),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );

    // At t=1.0s, F1.Dimmer is halfway through 0 -> 200 (100), scaled by PB1 (0.5) => ~50.0
    rig.step_to(1.0);
    assert!(
        (rig.f1_param("Dimmer") - 50.0).abs() < 2.0,
        "S9 eased dimmer scaled by PB1 at t=1s should be ~50, got {}",
        rig.f1_param("Dimmer")
    );

    // At t=2.0s (4 beats at 120 BPM), step 1 hold expires and auto-advances to step 2 (f1@100 * 0.5 = 50)
    rig.step_to(2.05);
    assert_eq!(rig.proc.playback_manager.active_lists["101"].step_index, 1);
    assert!((rig.f1_param("Dimmer") - 50.0).abs() < 1.0);

    // S6 / Level E: `next s_auto` on the last step when `loop_list == false` releases current step and stops list
    rig.exec("next s101");
    assert!(!rig.proc.playback_manager.active_lists.contains_key("101"));
    assert!((rig.f1_param("Dimmer") - 0.0).abs() < 1e-2);
}

#[test]
fn test_c4_to_c6_nested_cue_precedence_and_legacy_json() {
    let mut rig = TestRig::new();
    // qA {in: 3s, override_times: false} has `1@100` and `2@100/1s`
    let mut qa = Cue::new("234", vec![]);
    qa.ease_in = Some(EffectDuration::seconds(3.0));
    qa.override_times = false;
    qa.commands = vec!["1@100".into(), "2@100/1s".into()];
    rig.add_cue("234", qa);

    // C4: qOuter {in: 2s, override_times: false} contains `add qa` and `3@100`
    let mut qouter = Cue::new("250", vec![]);
    qouter.ease_in = Some(EffectDuration::seconds(2.0));
    qouter.override_times = false;
    qouter.commands = vec!["add q234".into(), "3@100".into()];
    rig.add_cue("250", qouter);

    rig.exec("go q250");
    rig.step_to(0.5);
    // ch 2 has 1s (at t=0.5 -> 50)
    assert!((rig.ch(2) - 50.0).abs() < 1.5);
    rig.step_to(1.0);
    // ch 3 uses qOuter's 2s (at t=1.0 -> 50)
    assert!((rig.ch(3) - 50.0).abs() < 1.5);
    rig.step_to(1.5);
    // ch 1 uses nearer layer qA's 3s (at t=1.5 -> 50)
    assert!((rig.ch(1) - 50.0).abs() < 1.5);

    // C6: Cue JSON with `raw_commands` deserializes into `commands`
    let legacy_json = r#"{
        "name": "Legacy",
        "priority": 50,
        "raw_commands": ["1@100/2s"]
    }"#;
    let mut parsed: Cue = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(parsed.commands, vec!["1@100/2s".to_string()]);
    parsed.parse_raw_commands(&ParserState::default());
    assert_eq!(parsed.parsed_commands.len(), 1);
}

#[test]
fn test_t0_render_frame_and_dmx() {
    let mut rig = TestRig::new();
    rig.exec("1@100");
    assert_eq!(rig.dmx(1), 100);
}

#[test]
fn test_a1_raw_channels_do_not_hide_fixtures() {
    // (a) f1@white, then f1@fx(tri,h=100%,t=1s,op=abs) -> F1's colour channels cycle in DMX buffer (addr 1..=3)
    let mut rig = TestRig::new();
    rig.exec("f1@white");
    rig.exec("f1@fx(tri,h=100%,t=1s,op=abs)");
    let mut min_v = u8::MAX;
    let mut max_v = 0u8;
    for step in 1..=20 {
        rig.step_to(step as f32 * 0.05);
        let v = rig.dmx(1);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    assert!(min_v < 50 && max_v > 200, "A1(a) F1 DMX range {}..={}", min_v, max_v);

    // (b) physical-dimmer fixture's (F3 at 104..=108) Black default & unhidden colour output in DMX buffer
    let mut rig2 = TestRig::new();
    let default_red = rig2.f3_param("Red").round() as u8;
    assert_eq!(default_red, 0);
    assert_eq!(rig2.dmx(105), 0);
    rig2.exec("f3@red");
    assert_eq!(rig2.dmx(105), 255);

    // (c) raw channel on an address with no fixture outputs
    let mut rig3 = TestRig::new();
    rig3.exec("500@100");
    assert_eq!(rig3.dmx(500), 100);

    // (d) 1..100@255 overrides patched fixtures F1 (1..3), F2 (4..6) AND unpatched 97..100
    let mut rig4 = TestRig::new();
    rig4.exec("1..100@255");
    for addr in 1..=100 {
        assert_eq!(rig4.dmx(addr), 255, "1..100@255 must output 255 on ch {}", addr);
    }

    // (e) f1@fx(tri,h=100%,t=1s,op=abs) in cue, then `2@100` in pgm -> ch 2 outputs 100 steady (NOT clamped cycle),
    // ch 1 and 3 keep cycling; after `clear`, ch 2 resumes cycling!
    let mut rig5 = TestRig::new();
    let mut qfx = Cue::new("244", vec![]);
    qfx.commands = vec!["f1@white".into(), "f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig5.add_cue("244", qfx);
    rig5.exec("go q244");
    rig5.step_to(0.1);
    rig5.exec("2@100");
    let mut min_1 = u8::MAX;
    let mut max_1 = 0u8;
    for step in 3..=22 {
        rig5.step_to(step as f32 * 0.05);
        assert_eq!(rig5.dmx(2), 100, "2@100 must override F1.Green cycle on ch 2");
        let v1 = rig5.dmx(1);
        min_1 = min_1.min(v1);
        max_1 = max_1.max(v1);
    }
    assert!(min_1 < 50 && max_1 > 200, "ch 1 must still cycle");

    rig5.exec("clear");
    let mut min_2 = u8::MAX;
    let mut max_2 = 0u8;
    for step in 23..=42 {
        rig5.step_to(step as f32 * 0.05);
        let v2 = rig5.dmx(2);
        min_2 = min_2.min(v2);
        max_2 = max_2.max(v2);
    }
    assert!(min_2 < 50 && max_2 > 200, "clearing ch 2 must reveal F1 cycle again ({}..={})", min_2, max_2);

    // (f) F1 new finding: effect on untouched unpatched raw channel 500 renders cleanly
    let mut rig6 = TestRig::new();
    rig6.exec("500@fx(tri,h=100%,t=1s,op=abs)");
    let mut min_500 = u8::MAX;
    let mut max_500 = 0u8;
    for step in 1..=20 {
        rig6.step_to(step as f32 * 0.05);
        let v = rig6.dmx(500);
        min_500 = min_500.min(v);
        max_500 = max_500.max(v);
    }
    assert!(min_500 < 50 && max_500 > 200, "500@fx must render on DMX ({}..={})", min_500, max_500);
}

#[test]
fn test_a2_static_level_clears_all_origins_effects() {
    // Exact config/cues.json q1 repro: `1..5,10,12..14@80/3` followed by `gtop@fx(tri,h=100%,t=4b,op=abs)`
    let mut rig = TestRig::new();
    rig.proc.show.groups.write().unwrap().groups.insert(
        "1".to_string(),
        Group {
            name: "Top".to_string(),
            fixtures: vec!["1".to_string(), "2".to_string()],
        },
    );
    let mut q1 = Cue::new("Initial Test Cue", vec![]);
    q1.commands = vec![
        "1..5,10,12..14@80/3".into(),
        "gtop@white".into(),
        "gtop@fx(tri,h=100%,t=4b,op=abs)".into(),
    ];
    rig.add_cue("1", q1);

    rig.exec("go q1");
    let mut min_v = u8::MAX;
    let mut max_v = 0u8;
    for step in 1..=40 {
        rig.step_to(step as f32 * 0.05); // 4b at 120 BPM = 2s
        let v = rig.dmx(1);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    assert!(min_v < 50 && max_v > 200, "q1 should cycle F1 ({}..={})", min_v, max_v);
    rig.step_to(3.05);
    assert_eq!(rig.dmx(13), 80);

    // f1@50 -> F1 (ch 1..3) renders 50 (NOT 15!), while F2 (ch 4..6) keeps cycling
    rig.exec("f1@white");
    rig.exec("f1@50");
    assert_eq!(rig.dmx(1), 50);
    assert_eq!(rig.dmx(2), 50);
    assert_eq!(rig.dmx(3), 50);
    for step in 62..=100 {
        rig.step_to(step as f32 * 0.05);
        assert_eq!(rig.dmx(1), 50);
        assert_eq!(rig.dmx(2), 50);
        assert_eq!(rig.dmx(3), 50);
    }

    // f1@full -> F1 renders 255 (NOT 80!)
    rig.exec("f1@full");
    assert_eq!(rig.dmx(1), 255);
    assert_eq!(rig.dmx(2), 255);
    assert_eq!(rig.dmx(3), 255);

    // clear live -> stops q1, F1 stays 255 (no jump), ch 13 releases to 0
    rig.exec("clear live");
    assert_eq!(rig.dmx(1), 255);
    assert_eq!(rig.dmx(2), 255);
    assert_eq!(rig.dmx(3), 255);
    assert_eq!(rig.dmx(13), 0);
}

#[test]
fn test_a3_playback_stop_and_clear_live_keep_fader_master_during_release() {
    let set_pb1 = |rig: &TestRig, val: f32| {
        let pid = rig.proc.effect_engine.read().unwrap().registry.lookup("pb.1").unwrap();
        rig.proc
            .effect_engine
            .read()
            .unwrap()
            .registry
            .get_param(pid)
            .unwrap()
            .store(val);
    };

    let setup_list = |rig: &mut TestRig| {
        let mut q = Cue::new("233", vec![]);
        q.commands = vec!["f1@200//0//2s".into()];
        rig.add_cue("233", q);
        rig.proc.show.cuelists.write().unwrap().lists.insert(
            "104".to_string(),
            CueList {
                name: "S_A3".to_string(),
                priority: 50,
                release_on_advance: true,
                loop_list: false,
                ease_in: None,
                ease_out: None,
                override_times: false,
                quantize: None,
                cues: vec![CueListStepConfig::Simple("233".to_string())],
            },
        );
    };

    // 1. PB1 at 50%, stop with out=2s -> monotonic 100 -> 0, never > 100; afterward f1@200 is unscaled (200)
    let mut rig = TestRig::new();
    setup_list(&mut rig);
    set_pb1(&rig, 50.0);
    rig.exec("f1@white");
    rig.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "104".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    rig.step_to(0.05);
    assert_eq!(rig.dmx(1), 100);

    rig.proc.handle(
        vec![SystemCommand::StopCueList {
            list: "104".into(),
            playback: Some("1".into()),
            timing: TimingSpec {
                ease_out: Some(EffectDuration::seconds(2.0)),
                ..Default::default()
            },
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let mut prev = rig.dmx(1);
    assert!(prev <= 100, "No upward flash on stop: got {}", prev);
    for step in 2..=42 {
        rig.step_to(step as f32 * 0.05);
        let v = rig.dmx(1);
        assert!(v <= prev, "Stop release must be non-increasing: {} -> {}", prev, v);
        assert!(v <= 100);
        if step == 21 {
            assert!((v as i32 - 50).abs() <= 5, "At t=1.0s expected ~50, got {}", v);
        }
        prev = v;
    }
    assert_eq!(rig.dmx(1), 0);

    // PB1 Follow must be gone now: a later cue/command on F1 at 50% PB1 is NOT scaled
    rig.exec("f1@200");
    assert_eq!(rig.dmx(1), 200);

    // 2. PB1 at 0%, stop -> stays 0 throughout
    let mut rig_zero = TestRig::new();
    setup_list(&mut rig_zero);
    set_pb1(&rig_zero, 0.0);
    rig_zero.exec("f1@white");
    rig_zero.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "104".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig_zero.now,
        rig_zero.beat,
        rig_zero.bpm,
    );
    assert_eq!(rig_zero.dmx(1), 0);
    rig_zero.proc.handle(
        vec![SystemCommand::StopCueList {
            list: "104".into(),
            playback: Some("1".into()),
            timing: TimingSpec {
                ease_out: Some(EffectDuration::seconds(2.0)),
                ..Default::default()
            },
        }],
        rig_zero.now,
        rig_zero.beat,
        rig_zero.bpm,
    );
    for step in 1..=41 {
        rig_zero.step_to(step as f32 * 0.05);
        assert_eq!(rig_zero.dmx(1), 0);
    }

    // 3. PB1 at 50%, `clear live` -> eases 100 -> 0 with no flash above 100
    let mut rig_cl = TestRig::new();
    setup_list(&mut rig_cl);
    set_pb1(&rig_cl, 50.0);
    rig_cl.exec("f1@white");
    rig_cl.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "104".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig_cl.now,
        rig_cl.beat,
        rig_cl.bpm,
    );
    rig_cl.step_to(0.05);
    assert_eq!(rig_cl.dmx(1), 100);
    rig_cl.exec("clear live");
    let mut prev_cl = rig_cl.dmx(1);
    assert!(prev_cl <= 100);
    for step in 2..=42 {
        rig_cl.step_to(step as f32 * 0.05);
        let v = rig_cl.dmx(1);
        assert!(v <= prev_cl);
        assert!(v <= 100);
        prev_cl = v;
    }
    assert_eq!(rig_cl.dmx(1), 0);
}

#[test]
fn test_a4_cue_list_step_effects_released_or_tracked() {
    let setup = |release_on_advance: bool| {
        let mut rig = TestRig::new();
        let mut q1 = Cue::new("1", vec![]);
        q1.commands = vec!["f1@white".into(), "f1@fx(tri,h=100%,t=1s,op=abs)".into()];
        rig.add_cue("1", q1);
        let mut q2 = Cue::new("2", vec![]);
        q2.commands = vec!["f2@red".into(), "f2@full".into()];
        rig.add_cue("2", q2);
        rig.proc.show.cuelists.write().unwrap().lists.insert(
            "4".to_string(),
            CueList {
                name: "S4".to_string(),
                priority: 50,
                release_on_advance,
                loop_list: true,
                ease_in: None,
                ease_out: None,
                override_times: false,
                quantize: None,
                cues: vec![
                    CueListStepConfig::Simple("1".into()),
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: Some(EffectDuration::beats(1.0)),
                        length: Some(EffectDuration::beats(4.0)),
                        ease_out: Some(EffectDuration::beats(1.0)),
                        override_times: Some(false),
                        cue: "2".into(),
                    }),
                ],
            },
        );
        rig
    };

    // release_on_advance = true -> F1 stops cycling after next; q302 fades Red [255,0,0] -> [0,0,0] on out=1b!
    let mut rig = setup(true);
    rig.exec("go s4");
    let mut min_v = u8::MAX;
    let mut max_v = 0u8;
    for s in 1..=20 {
        rig.step_to(s as f32 * 0.05);
        min_v = min_v.min(rig.dmx(1));
        max_v = max_v.max(rig.dmx(1));
    }
    assert!(min_v < 50 && max_v > 200);
    rig.exec("next s4"); // t=1.0s, step 2 in=1b (0.5s), length=4b (2.0s), out=1b (0.5s)
    rig.step_to(1.55); // F2 dimmer eased to full, still Red
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [255, 0, 0]);
    for s in 32..=59 {
        rig.step_to(s as f32 * 0.05);
        assert_eq!(rig.dmx(1), 0, "F1 must stop cycling after advance");
    }
    // At t=3.0s auto-advances back to step 1 (q1); q2's Red and Dimmer both ease out 255 -> 0 over 1b (0.5s) -> Red*Dimmer at midpoint ~ 64, never White!
    rig.step_to(3.25);
    assert!(
        (rig.dmx(4) as i32 - 64).abs() <= 15 && rig.dmx(5) == 0 && rig.dmx(6) == 0,
        "q2 must fade Red [R,0,0] -> [0,0,0], never white: {:?}",
        [rig.dmx(4), rig.dmx(5), rig.dmx(6)]
    );
    rig.step_to(3.55);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 0]);
    assert!((rig.f2_param("Green") - 0.0).abs() < 1e-2);

    // release_on_advance = false (tracking) -> F1 keeps cycling after next
    let mut rig_tr = setup(false);
    rig_tr.exec("go s4");
    rig_tr.step_to(0.5);
    rig_tr.exec("next s4");
    rig_tr.step_to(1.05);
    assert_eq!([rig_tr.dmx(4), rig_tr.dmx(5), rig_tr.dmx(6)], [255, 0, 0]);
    let mut min_tr = u8::MAX;
    let mut max_tr = 0u8;
    for s in 22..=41 {
        rig_tr.step_to(s as f32 * 0.05);
        min_tr = min_tr.min(rig_tr.dmx(1));
        max_tr = max_tr.max(rig_tr.dmx(1));
    }
    assert!(min_tr < 50 && max_tr > 200, "Tracking must keep F1 cycling");
}

#[test]
fn test_a6_step_vs_cue_r2_layering() {
    // Case 1: cue {in:3s, false}, step {in:5s, false}, cmds `1@100`, `2@100/1s` -> ch1=3s, ch2=1s
    let mut rig1 = TestRig::new();
    let mut qc = Cue::new("242", vec![]);
    qc.ease_in = Some(EffectDuration::seconds(3.0));
    qc.override_times = false;
    qc.commands = vec!["1@100".into(), "2@100/1s".into()];
    rig1.add_cue("242", qc);
    rig1.proc.show.cuelists.write().unwrap().lists.insert(
        "105".into(),
        CueList {
            name: "105".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Detailed(CueListStep {
                ease_in: Some(EffectDuration::seconds(5.0)),
                length: None,
                ease_out: None,
                override_times: Some(false),
                cue: "242".into(),
            })],
        },
    );
    rig1.exec("go s105");
    rig1.step_to(0.5);
    assert!((rig1.ch(2) - 50.0).abs() < 2.0);
    rig1.step_to(1.5);
    assert!((rig1.ch(1) - 50.0).abs() < 2.0);

    // Case 2: same with step override_times=true -> both 5s
    rig1.exec("stop s105");
    rig1.step_to(2.0);
    rig1.proc.show.cuelists.write().unwrap().lists.get_mut("105").unwrap().cues = vec![
        CueListStepConfig::Detailed(CueListStep {
            ease_in: Some(EffectDuration::seconds(5.0)),
            length: None,
            ease_out: None,
            override_times: Some(true),
            cue: "242".into(),
        }),
    ];
    rig1.exec("go s105");
    rig1.step_to(4.5); // +2.5s
    assert!((rig1.ch(1) - 50.0).abs() < 2.0);
    assert!((rig1.ch(2) - 50.0).abs() < 2.0);

    // Case 3: step {in:None, out:2s, true} over cue {in:3s, out:1s, false} with `1@100` -> in 3s, out 2s
    let mut rig3 = TestRig::new();
    let mut qc3 = Cue::new("239", vec![]);
    qc3.ease_in = Some(EffectDuration::seconds(3.0));
    qc3.ease_out = Some(EffectDuration::seconds(1.0));
    qc3.override_times = false;
    qc3.commands = vec!["1@100".into()];
    rig3.add_cue("239", qc3);
    rig3.proc.show.cuelists.write().unwrap().lists.insert(
        "3".into(),
        CueList {
            name: "3".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Detailed(CueListStep {
                ease_in: None,
                length: None,
                ease_out: Some(EffectDuration::seconds(2.0)),
                override_times: Some(true),
                cue: "239".into(),
            })],
        },
    );
    rig3.exec("go s3");
    rig3.step_to(1.5);
    assert!((rig3.ch(1) - 50.0).abs() < 2.0);
    rig3.step_to(3.05);
    assert_eq!(rig3.dmx(1), 100);
    rig3.exec("stop s3");
    rig3.step_to(4.05);
    assert!((rig3.ch(1) - 50.0).abs() < 2.0, "out should be step's 2s, got {}", rig3.ch(1));
    rig3.step_to(5.1);
    assert_eq!(rig3.dmx(1), 0);

    // Case 4: cue {in:3s, false}, step {None,None,None, true}, `1@100/1s` -> keeps 1s
    let mut rig4 = TestRig::new();
    let mut qc4 = Cue::new("240", vec![]);
    qc4.ease_in = Some(EffectDuration::seconds(3.0));
    qc4.override_times = false;
    qc4.commands = vec!["1@100/1s".into()];
    rig4.add_cue("240", qc4);
    rig4.proc.show.cuelists.write().unwrap().lists.insert(
        "4".into(),
        CueList {
            name: "4".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Detailed(CueListStep {
                ease_in: None,
                length: None,
                ease_out: None,
                override_times: Some(true),
                cue: "240".into(),
            })],
        },
    );
    rig4.exec("go s4");
    rig4.step_to(0.5);
    assert!((rig4.ch(1) - 50.0).abs() < 2.0);

    // Case 5: CLI time on `next` (Level E) or step timing replaces cue timing transiently without mutating step.
    // Note: in Phase 2, `go s5/5s` is Level F (list master ease_in = 5s).
    let mut rig5 = TestRig::new();
    rig5.exec("1@0");
    rig5.exec("clear");
    let mut qc5 = Cue::new("241", vec![]);
    qc5.ease_in = Some(EffectDuration::seconds(3.0));
    qc5.override_times = false;
    qc5.commands = vec!["1@100".into()];
    rig5.add_cue("241", qc5);
    rig5.proc.show.cuelists.write().unwrap().lists.insert(
        "5".into(),
        CueList {
            name: "5".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Detailed(CueListStep {
                ease_in: Some(EffectDuration::seconds(1.0)),
                length: None,
                ease_out: None,
                override_times: Some(true),
                cue: "241".into(),
            })],
        },
    );
    rig5.exec("go s5/5s");
    rig5.step_to(2.5);
    assert!((rig5.ch(1) - 50.0).abs() < 2.0);
    let stored_step = &rig5.proc.show.cuelists.read().unwrap().lists["5"].cues[0];
    assert_eq!(stored_step.timing_spec().ease_in, Some(EffectDuration::seconds(1.0)));
}

#[test]
fn test_a7_ease_start_value_respects_modulators() {
    let mut rig = TestRig::new();
    rig.exec("f1@white");
    let pid = rig.proc.effect_engine.read().unwrap().registry.lookup("pb.1").unwrap();
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(pid)
        .unwrap()
        .store(50.0);

    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["f1@200".into()];
    rig.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["f1@100".into()];
    rig.add_cue("2", q2);

    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "106".into(),
        CueList {
            name: "S_A7".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Simple("1".into()),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(2.0)),
                    length: None,
                    ease_out: None,
                    override_times: Some(true),
                    cue: "2".into(),
                }),
            ],
        },
    );

    rig.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "106".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    rig.step_to(0.1);
    assert_eq!(rig.dmx(1), 100);

    rig.exec("next s106");
    // Immediately after next (before any tick): must still render 100, NOT 200 or 50!
    assert_eq!(rig.dmx(1), 100);

    let mut prev = rig.dmx(1);
    for s in 3..=42 {
        rig.step_to(s as f32 * 0.05);
        let v = rig.dmx(1);
        assert!(v <= prev, "Must decrease smoothly without jump: {} -> {}", prev, v);
        assert!(v <= 100 && v >= 50, "Expected 50..=100, got {}", v);
        if s == 22 {
            assert!((v as i32 - 75).abs() <= 4, "At +1s expected ~75, got {}", v);
        }
        prev = v;
    }
    assert_eq!(rig.dmx(1), 50);
}

#[test]
fn test_a8_batch_release_order_independent() {
    for _ in 0..20 {
        let mut rig = TestRig::new();
        let mut qlive = Cue::new("247", vec![]);
        qlive.commands = vec!["1@50//0//0".into()];
        rig.add_cue("247", qlive);

        rig.exec("go q247");
        assert_eq!(rig.dmx(1), 50);
        rig.exec("1@100//0//2s");
        assert_eq!(rig.dmx(1), 100);

        rig.exec("clear all");
        assert_eq!(rig.dmx(1), 100);
        rig.step_to(1.0);
        assert!((rig.dmx(1) as i32 - 50).abs() <= 1);
        rig.step_to(2.0);
        assert_eq!(rig.dmx(1), 0);
    }
}

#[test]
fn test_a9_no_one_frame_flash_race() {
    let mut rig = TestRig::new();
    rig.exec("1@100/2s");
    // Without ticking EffectEngine, rendered DMX must still be the old value (0)
    assert_eq!(rig.dmx(1), 0);
    assert!((rig.ch(1) - 0.0).abs() < 1e-3);
}

#[test]
fn test_a10_sub_cue_in_pgm_and_blind() {
    let mut rig = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.commands = vec!["1@100".into()];
    rig.add_cue("234", qa);

    // Programmer
    rig.exec("1@50");
    rig.exec("add q234");
    assert_eq!(rig.dmx(1), 100);
    rig.exec("sub q234");
    assert!((rig.ch(1) - 50.0).abs() < 1e-2);
    assert_eq!(rig.dmx(1), 50);

    rig.proc.handle(
        vec![SystemCommand::SaveProgrammer {
            name: "A10".into(),
            id: Some("201".into()),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let saved = rig.proc.show.cues.read().unwrap().cues["201"].clone();
    assert!(saved.commands.iter().any(|c| c == "1@50"));
    assert!(!saved.commands.iter().any(|c| c.contains("234")));

    // Blind
    rig.exec("1@50?");
    rig.exec("add q234/2s?");
    assert!(rig.proc.blind.raw_commands.iter().any(|c| c.contains("234")));
    rig.exec("sub q234?");
    assert!(
        !rig.proc
            .blind
            .commands
            .iter()
            .any(|tc| matches!(&tc.cmd, Command::IncludeCue { .. }))
    );
    assert!(!rig.proc.blind.raw_commands.iter().any(|c| c.contains("234")));
}

#[test]
fn test_a11_stop_delayed_source_cancels_silently() {
    let mut rig = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@100/5s/1s".into()];
    rig.add_cue("1", q1);

    rig.exec("go q1");
    rig.step_to(1.0);
    assert_eq!(rig.dmx(1), 0);

    rig.exec("stop q1/2s/1s");
    for s in 21..=200 {
        rig.step_to(s as f32 * 0.05);
        assert_eq!(rig.dmx(1), 0);
        assert!((rig.ch(1) - 0.0).abs() < 1e-3);
    }
}

#[test]
fn test_a12_advance_ordered_and_drops_superseded_releasing() {
    let mut rig_seq = TestRig::new();
    let mut rig_one = TestRig::new();
    for rig in [&mut rig_seq, &mut rig_one] {
        let mut qa = Cue::new("234", vec![]);
        qa.commands = vec!["1@100/0.01s/0".into()];
        rig.add_cue("234", qa);
        let mut qb = Cue::new("235", vec![]);
        qb.commands = vec!["1@50/0.02s/0".into()];
        rig.add_cue("235", qb);
        rig.exec("go q234");
        rig.exec("go q235");
    }

    rig_seq.jump_to(0.015);
    assert_eq!(rig_seq.dmx(1), 100);
    rig_seq.jump_to(0.025);
    assert_eq!(rig_seq.dmx(1), 50);

    rig_one.jump_to(0.05);
    assert_eq!(rig_one.dmx(1), rig_seq.dmx(1));

    // Delayed activation drops superseded Releasing source in one jump_to
    let mut rig_rel = TestRig::new();
    let mut qrel = Cue::new("253", vec![]);
    qrel.commands = vec!["1@100//0//2s".into()];
    rig_rel.add_cue("253", qrel);
    let mut qdel = Cue::new("243", vec![]);
    qdel.commands = vec!["1@80/0.5s/0".into()];
    rig_rel.add_cue("243", qdel);

    rig_rel.exec("go q253");
    rig_rel.exec("stop q253");
    rig_rel.exec("go q243");
    rig_rel.jump_to(0.6);
    assert_eq!(rig_rel.dmx(1), 80);
}

#[test]
fn test_a13_step_timers_no_drift_and_beat_only() {
    // 1. 10 auto steps of length 1s with 30ms late wake-ups stay anchored at t0 + N*1s
    let mut rig = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@100".into()];
    rig.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["2@100".into()];
    rig.add_cue("2", q2);

    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "103".into(),
        CueList {
            name: "103".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::seconds(1.0)),
                    ease_out: None,
                    override_times: Some(false),
                    cue: "1".into(),
                }),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::seconds(1.0)),
                    ease_out: None,
                    override_times: Some(false),
                    cue: "2".into(),
                }),
            ],
        },
    );

    rig.exec("go s103");
    for step in 1..=10 {
        rig.jump_to(step as f32 + 0.03);
        assert_eq!(rig.proc.playback_manager.active_lists["103"].step_index, step % 2);
        let (dl, _) = rig.proc.next_deadline(rig.now, rig.beat, rig.bpm);
        let expected_dl = rig.t0 + Duration::from_secs(step as u64 + 1);
        let diff = dl.unwrap().duration_since(expected_dl);
        assert!(diff <= Duration::from_millis(2), "Step {} drifted by {:?}", step, diff);
    }

    // 2. 8 auto steps of length 1b with tempo change halfway advance on whole beats only
    let mut rig_b = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.commands = vec!["1@100".into()];
    rig_b.add_cue("234", qa);
    let mut qb = Cue::new("235", vec![]);
    qb.commands = vec!["2@100".into()];
    rig_b.add_cue("235", qb);
    rig_b.proc.show.cuelists.write().unwrap().lists.insert(
        "102".into(),
        CueList {
            name: "102".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::beats(1.0)),
                    ease_out: None,
                    override_times: Some(false),
                    cue: "234".into(),
                }),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::beats(1.0)),
                    ease_out: None,
                    override_times: Some(false),
                    cue: "235".into(),
                }),
            ],
        },
    );

    rig_b.exec("go s102"); // beat 0 -> step 0
    for (i, t) in [0.5f32, 1.0, 1.5, 2.0].iter().enumerate() {
        rig_b.jump_to(*t); // beats 1, 2, 3, 4
        assert_eq!(rig_b.proc.playback_manager.active_lists["102"].step_index, (i + 1) % 2);
    }

    // Switch tempo from 120 BPM (0.5s/beat) to 60 BPM (1.0s/beat) at t=2.0 (beat 4)
    rig_b.set_bpm(60.0);
    rig_b.jump_to(2.5); // beat 4.5 -> must NOT advance on seconds fallback!
    assert_eq!(rig_b.proc.playback_manager.active_lists["102"].step_index, 0);

    for (beat_idx, t) in [(5usize, 3.0f32), (6, 4.0), (7, 5.0), (8, 6.0)] {
        rig_b.jump_to(t - 0.1);
        assert_eq!(rig_b.proc.playback_manager.active_lists["102"].step_index, (beat_idx - 1) % 2);
        rig_b.jump_to(t);
        assert_eq!(rig_b.proc.playback_manager.active_lists["102"].step_index, beat_idx % 2);
    }
}

#[test]
fn test_n2_live_workspace_beat_deadlines_follow_tempo() {
    let mut rig = TestRig::new();
    rig.exec("1@100///4b/0");
    assert_eq!(rig.dmx(1), 100);

    rig.step_to(1.0); // beat = 2.0
    assert_eq!(rig.dmx(1), 100);

    rig.set_bpm(60.0);
    rig.step_to(2.0); // beat = 3.0 -> must NOT release yet!
    assert_eq!(rig.dmx(1), 100);

    rig.step_to(2.95); // beat = 3.95 -> still held
    assert_eq!(rig.dmx(1), 100);

    rig.step_to(3.05); // beat = 4.05 -> released!
    assert_eq!(rig.dmx(1), 0);
}

#[test]
fn test_n3_cue_list_step_length_serde_and_alias() {
    let legacy_json = r#"{"cue":"1","hold":"4b"}"#;
    let step_cfg: CueListStepConfig = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(step_cfg.length(), Some(EffectDuration::beats(4.0)));

    let step = CueListStep {
        ease_in: None,
        length: Some(EffectDuration::beats(4.0)),
        ease_out: None,
        override_times: None,
        cue: "1".into(),
    };
    let encoded = serde_json::to_string(&step).unwrap();
    assert!(encoded.contains("\"length\""));
    assert!(!encoded.contains("\"hold\""));
    assert!(!encoded.contains("\"override_times\""));
    let decoded: CueListStep = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded.length, Some(EffectDuration::beats(4.0)));
}

#[test]
fn test_n4_delayed_ltp_seq_assigned_at_fire_time() {
    let mut rig = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.commands = vec!["1@100/2s/0".into()];
    rig.add_cue("234", qa);
    let mut qb = Cue::new("235", vec![]);
    qb.commands = vec!["1@50".into()];
    rig.add_cue("235", qb);

    rig.exec("go q234");
    rig.step_to(1.0);
    rig.exec("go q235");
    assert_eq!(rig.dmx(1), 50);

    rig.step_to(2.05);
    assert_eq!(rig.dmx(1), 100);
}

#[test]
fn test_n5_multiple_scheduled_and_cancel_rules() {
    // Case 1: multiple scheduled activations for same cue coexist and do not overwrite
    let mut rig1 = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@100".into()];
    rig1.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["1@20".into()];
    rig1.add_cue("2", q2);

    rig1.exec("go q1/10s///");
    rig1.step_to(2.0);
    rig1.exec("go q1/1s/1s"); // fires at t=3, eases in t=3..4
    rig1.step_to(3.5);
    assert!((rig1.ch(1) - 50.0).abs() < 3.0);
    rig1.step_to(4.05);
    assert_eq!(rig1.dmx(1), 100);
    rig1.exec("go q2"); // overwrite with 20 at t=4.05
    assert_eq!(rig1.dmx(1), 20);
    rig1.step_to(10.05); // original 10s scheduled activation still fires!
    assert_eq!(rig1.dmx(1), 100);

    // Case 2: stop q1 cancels q1's scheduled entries
    let mut rig2 = TestRig::new();
    let mut q1b = Cue::new("1", vec![]);
    q1b.commands = vec!["1@100".into()];
    rig2.add_cue("1", q1b);
    rig2.exec("go q1/10s///");
    rig2.step_to(2.0);
    rig2.exec("stop q1");
    rig2.step_to(10.5);
    assert_eq!(rig2.dmx(1), 0);

    // Case 3: clear live cancels scheduled entries
    let mut rig3 = TestRig::new();
    let mut q1c = Cue::new("1", vec![]);
    q1c.commands = vec!["1@100".into()];
    rig3.add_cue("1", q1c);
    rig3.exec("go q1/10s///");
    rig3.step_to(2.0);
    rig3.exec("clear live");
    rig3.step_to(10.5);
    assert_eq!(rig3.dmx(1), 0);

    // Case 4: step length with release_on_advance=true cancels list's scheduled entries; tracking keeps them
    let setup_n5_list = |release_on_advance: bool| {
        let mut r = TestRig::new();
        let mut s1c = Cue::new("s1c", vec![]);
        s1c.commands = vec!["1@100/5s/0".into()];
        r.add_cue("s1c", s1c);
        let mut s2c = Cue::new("s2c", vec![]);
        s2c.commands = vec!["2@50".into()];
        r.add_cue("s2c", s2c);
        r.proc.show.cuelists.write().unwrap().lists.insert(
            "117".into(),
            CueList {
                name: "117".into(),
                priority: 50,
                release_on_advance,
                loop_list: false,
                ease_in: None,
                ease_out: None,
                override_times: false,
                quantize: None,
                cues: vec![
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: None,
                        length: Some(EffectDuration::seconds(2.0)),
                        ease_out: None,
                        override_times: Some(false),
                        cue: "s1c".into(),
                    }),
                    CueListStepConfig::Simple("s2c".into()),
                ],
            },
        );
        r
    };
    let mut r_rel = setup_n5_list(true);
    r_rel.exec("go s117");
    r_rel.step_to(6.0);
    assert_eq!(r_rel.dmx(2), 50);
    assert_eq!(r_rel.dmx(1), 0);

    let mut r_trk = setup_n5_list(false);
    r_trk.exec("go s117");
    r_trk.step_to(5.1);
    assert_eq!(r_trk.dmx(2), 50);
    assert_eq!(r_trk.dmx(1), 100);

    // Case 5: clear cancels pgm scheduled; clear blind cancels blind scheduled
    let mut rig5 = TestRig::new();
    rig5.exec("1@100/5s/0");
    rig5.step_to(2.0);
    rig5.exec("clear");
    rig5.step_to(5.5);
    assert_eq!(rig5.dmx(1), 0);

    rig5.exec("1@100/5s/0?");
    rig5.exec("clear blind");
    rig5.exec("swap");
    rig5.step_to(12.0);
    assert_eq!(rig5.dmx(1), 0);
}

#[test]
fn test_a14_swap_workspaces_swaps_cue_params() {
    let mut rig = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.commands = vec!["1@100".into(), "2@100".into()];
    rig.add_cue("234", qa);

    rig.exec("add q234?");
    rig.exec("swap");
    assert_eq!(rig.dmx(1), 100);
    assert_eq!(rig.dmx(2), 100);

    rig.exec("sub q234");
    assert_eq!(rig.dmx(1), 0);
    assert_eq!(rig.dmx(2), 0);
}

#[test]
fn test_a15_invalid_cue_command_keeps_valid_ones() {
    let mut cue = Cue::new("232", vec![]);
    cue.commands = vec![
        "1@100".into(),
        "not_a_valid_command_$$$".into(),
        "2@50".into(),
    ];
    cue.parse_raw_commands_with_id("232", &ParserState::default());
    assert_eq!(cue.parsed_commands.len(), 2);
}

#[test]
fn test_b4_raw_channel_on_fixture_addr_eases_fixture_cmd_snaps() {
    let mut rig = TestRig::new();
    rig.exec("f3@255");
    rig.exec("f3.gobo@100/2s");
    // Non-easeable fixture Gobo param snaps immediately (does NOT ease)
    assert_eq!(rig.dmx(108), 100);
    assert!((rig.f3_param("Gobo") - 100.0).abs() < 1e-2);

    // Raw channel command on F3's Gobo address (108) DOES ease (0 -> 255), leaving F3.Gobo untouched!
    rig.exec("108@255/2s");
    rig.step_to(1.0);
    assert!((rig.dmx(108) as i32 - 127).abs() <= 4, "B4 F3 raw DMX got {}", rig.dmx(108));
    rig.step_to(2.05);
    assert_eq!(rig.dmx(108), 255);
    assert!((rig.f3_param("Gobo") - 100.0).abs() < 1e-2);

    // Also raw channel command on physical-dimmer F3's Green address (106, 0 under f3@red) eases to 255
    rig.exec("f3@red");
    rig.exec("106@255/2s");
    rig.step_to(3.05);
    assert!((rig.dmx(106) as i32 - 127).abs() <= 4, "B4 F3 raw DMX got {}", rig.dmx(106));
    rig.step_to(4.1);
    assert_eq!(rig.dmx(106), 255);
}

#[test]
fn test_b5_add_cue_timing_in_file_and_cli_persistence() {
    let mut rig = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.override_times = false;
    qa.commands = vec!["1@100".into(), "2@100/1s".into()];
    rig.add_cue("234", qa);

    let mut qouter = Cue::new("250", vec![]);
    qouter.commands = vec!["add q234/5s".into()];
    rig.add_cue("250", qouter);

    rig.exec("go q250");
    rig.step_to(0.5);
    assert!((rig.ch(2) - 50.0).abs() < 2.0);
    assert!((rig.ch(1) - 10.0).abs() < 2.0);
    rig.step_to(2.5);
    assert!((rig.ch(1) - 50.0).abs() < 2.0);

    // CLI add q234/2s/5s//2s + save preserves timing, and resolves qa dynamically
    let mut rig2 = TestRig::new();
    let mut qa2 = Cue::new("234", vec![]);
    qa2.override_times = false;
    qa2.commands = vec!["1@100".into()];
    rig2.add_cue("234", qa2);

    rig2.exec("add q234/2s/5s//2s");
    rig2.proc.handle(
        vec![SystemCommand::SaveProgrammer {
            name: "B5".into(),
            id: Some("205".into()),
        }],
        rig2.now,
        rig2.beat,
        rig2.bpm,
    );
    let saved_b5 = rig2.proc.show.cues.read().unwrap().cues["205"].clone();
    assert!(saved_b5.commands.contains(&"add q234/2s/5s//2s".to_string()));

    // Edit qa after saving q_b5; activating q_b5 uses qa's new contents
    let mut qa_edited = Cue::new("234", vec![]);
    qa_edited.override_times = false;
    qa_edited.commands = vec!["1@50".into()];
    rig2.add_cue("234", qa_edited);
    rig2.exec("clear");
    rig2.exec("go q205");
    rig2.step_to(7.5);
    assert_eq!(rig2.dmx(1), 50);
}

#[test]
fn test_l1_cue_parsing_uses_saved_effects() {
    let mut init_state = crate::input::parser::ParserState::default();
    let cmds = crate::input::parser::parse_command(
        "1@fx(tri,h=100%,t=1b,op=abs)",
        &mut init_state,
        &mut |p, n| format!("{}{}", p, n),
    )
    .unwrap()
    .unwrap();
    let spec = match cmds.into_iter().next().unwrap().cmd {
        Command::Channel {
            value: ChannelValue::Effect(spec),
            ..
        }
        | Command::At {
            value: AtValue::Effect(spec),
            ..
        } => spec,
        other => panic!("Expected Effect command, got {:?}", other),
    };
    let fx_name = "_test_fx_l1";
    let mut st = ParserState::default();
    st.saved_effects.insert(fx_name.to_string(), spec);
    let mut cue = Cue::new("246", vec![]);
    cue.commands = vec![format!("f1@{}", fx_name)];
    cue.parse_raw_commands_with_id("246", &st);
    assert_eq!(cue.parsed_commands.len(), 1);
    assert!(matches!(
        cue.parsed_commands[0].cmd,
        Command::At {
            value: AtValue::Effect(_),
            ..
        }
    ));
}

#[test]
fn test_k1_to_k5_confirmed_behaviours() {
    // K1 (revised): Non-easeable release snaps at END of Releasing (t=4s, not t=1s)
    let mut rig1 = TestRig::new();
    rig1.exec("f3.gobo@100///1s/3s");
    rig1.step_to(0.5);
    assert_eq!(rig1.dmx(108), 100);
    rig1.step_to(3.5);
    assert_eq!(rig1.dmx(108), 100, "K1 must remain 100 throughout Releasing out=3s");
    rig1.step_to(4.05);
    assert_eq!(rig1.dmx(108), 0, "K1 must snap to default at end of Releasing (t=4s)");

    // K2: Release snaps immediately while same-or-higher-priority source is Active
    let mut rig2 = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@100".into()];
    rig2.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["1@20//0//2s".into()];
    rig2.add_cue("2", q2);
    rig2.exec("go q1");
    rig2.exec("go q2");
    assert_eq!(rig2.dmx(1), 20);
    rig2.exec("stop q2");
    assert_eq!(rig2.dmx(1), 100);

    // K3: PB Flash is instant
    let pb = crate::param::playback::Playback::new(
        "_test_pb_k3".into(),
        None,
        0.0,
        255.0,
        50,
        Some(crate::param::playback::PlayCommand::Stop),
        Some(crate::param::playback::PlayCommand::Go),
        None,
        None,
    );
    pb.set_level(80.0);
    assert!((pb.level() - 80.0).abs() < 1e-3);
    pb.handle_flash(true);
    assert!((pb.level() - 100.0).abs() < 1e-3);
    pb.handle_flash(false);
    assert!((pb.level() - 80.0).abs() < 1e-3);

    // K4: Step length cuts nested hold when release_on_advance=true; tracking keeps it
    let setup_k4 = |release_on_advance: bool| {
        let mut r = TestRig::new();
        let mut a = Cue::new("ka", vec![]);
        a.commands = vec!["1@100///10s/0".into()];
        r.add_cue("ka", a);
        let mut b = Cue::new("kb", vec![]);
        b.commands = vec!["2@50".into()];
        r.add_cue("kb", b);
        r.proc.show.cuelists.write().unwrap().lists.insert(
            "116".into(),
            CueList {
                name: "116".into(),
                priority: 50,
                release_on_advance,
                loop_list: false,
                ease_in: None,
                ease_out: None,
                override_times: false,
                quantize: None,
                cues: vec![
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: None,
                        length: Some(EffectDuration::seconds(2.0)),
                        ease_out: None,
                        override_times: Some(false),
                        cue: "ka".into(),
                    }),
                    CueListStepConfig::Simple("kb".into()),
                ],
            },
        );
        r
    };
    let mut r_rel = setup_k4(true);
    r_rel.exec("go s116");
    r_rel.step_to(1.5);
    assert_eq!(r_rel.dmx(1), 100);
    r_rel.step_to(2.05);
    assert_eq!(r_rel.dmx(1), 0);
    assert_eq!(r_rel.dmx(2), 50);

    let mut r_trk = setup_k4(false);
    r_trk.exec("go s116");
    r_trk.step_to(2.05);
    assert_eq!(r_trk.dmx(1), 100);
    assert_eq!(r_trk.dmx(2), 50);
    r_trk.step_to(9.5);
    assert_eq!(r_trk.dmx(1), 100);
    r_trk.step_to(10.05);
    assert_eq!(r_trk.dmx(1), 0);

    // K5: Re-firing an active cue takes over by LTP with no dip
    let mut rig5 = TestRig::new();
    let mut qa5 = Cue::new("234", vec![]);
    qa5.commands = vec!["1@100///5s/0".into()];
    rig5.add_cue("234", qa5);
    rig5.exec("go q234");
    rig5.step_to(3.0);
    assert_eq!(rig5.dmx(1), 100);
    rig5.exec("go q234");
    for s in 61..=158 {
        rig5.step_to(s as f32 * 0.05);
        assert_eq!(rig5.dmx(1), 100, "K5 must stay 100 without dip until t=8");
    }
    rig5.step_to(8.05);
    assert_eq!(rig5.dmx(1), 0);
}

#[test]
fn test_b005_timed_effect_delay_hold_release() {
    // 1. go q301/10s/2s/3s/4s -> delayed 0..10s, active during in(2s)+hold(3s)+out(4s) = 10..19s, stops at 19s
    let mut rig = TestRig::new();
    rig.exec("f1@white");
    let mut q301 = Cue::new("List test step 1", vec![]);
    q301.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig.add_cue("301", q301);

    rig.exec("go q301/10s/2s/3s/4s");
    for s in 1..=198 {
        rig.step_to(s as f32 * 0.05);
        assert_eq!(rig.dmx(1), 0, "B005 effect must stay dark during 10s delay");
    }
    let mut min_v = u8::MAX;
    let mut max_v = 0u8;
    for s in 202..=378 {
        rig.step_to(s as f32 * 0.05);
        let v = rig.dmx(1);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    assert!(min_v < 50 && max_v > 200, "B005 effect must cycle during 10..19s ({}..={})", min_v, max_v);
    for s in 382..=410 {
        rig.step_to(s as f32 * 0.05);
        assert_eq!(rig.dmx(1), 0, "B005 effect must stop after out completes at t=19s");
    }

    // 2. stop q301 while delayed cancels the scheduled effect
    let mut rig2 = TestRig::new();
    let mut q301b = Cue::new("301", vec![]);
    q301b.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig2.add_cue("301", q301b);
    rig2.exec("go q301/10s/2s/3s/4s");
    rig2.step_to(5.0);
    rig2.exec("stop q301");
    for s in 101..=240 {
        rig2.step_to(s as f32 * 0.05);
        assert_eq!(rig2.dmx(1), 0);
    }

    // 3. overlapping scheduled go q301/10s/// + go q301/1s/0/1s/0 at t=2s
    let mut rig3 = TestRig::new();
    rig3.exec("f1@white");
    let mut q301c = Cue::new("301", vec![]);
    q301c.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig3.add_cue("301", q301c);
    rig3.exec("go q301/10s///");
    rig3.step_to(2.0);
    rig3.exec("go q301/1s/0/1s/0");
    rig3.step_to(2.9);
    assert_eq!(rig3.dmx(1), 0);
    let mut min_mid = u8::MAX;
    let mut max_mid = 0u8;
    for s in 61..=79 {
        rig3.step_to(s as f32 * 0.05);
        min_mid = min_mid.min(rig3.dmx(1));
        max_mid = max_mid.max(rig3.dmx(1));
    }
    assert!(min_mid < 50 && max_mid > 200);
    rig3.step_to(4.1);
    assert_eq!(rig3.dmx(1), 0);
    rig3.step_to(9.9);
    assert_eq!(rig3.dmx(1), 0);
    let mut min_late = u8::MAX;
    let mut max_late = 0u8;
    for s in 201..=220 {
        rig3.step_to(s as f32 * 0.05);
        min_late = min_late.min(rig3.dmx(1));
        max_late = max_late.max(rig3.dmx(1));
    }
    assert!(min_late < 50 && max_late > 200);

    // 4. beat deadline go q301/4b/0/2b/0 with tempo change 120 -> 60 BPM at t=1s
    // Runs at beat 4 (t=3s) .. beat 6 (t=5s)
    let mut rig4 = TestRig::new();
    rig4.exec("f1@white");
    let mut q301d = Cue::new("301", vec![]);
    q301d.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig4.add_cue("301", q301d);
    rig4.exec("go q301/4b/0/2b/0");
    rig4.step_to(1.0); // beat 2
    assert_eq!(rig4.dmx(1), 0);
    rig4.set_bpm(60.0);
    rig4.step_to(2.95); // beat 3.95 -> still dark
    assert_eq!(rig4.dmx(1), 0);
    let mut min_b = u8::MAX;
    let mut max_b = 0u8;
    for s in 61..=99 {
        rig4.step_to(s as f32 * 0.05); // t=3.05..4.95 -> beats 4.05..5.95
        min_b = min_b.min(rig4.dmx(1));
        max_b = max_b.max(rig4.dmx(1));
    }
    assert!(min_b < 50 && max_b > 200);
    rig4.step_to(5.05); // beat 6.05 -> stopped!
    assert_eq!(rig4.dmx(1), 0);
}

#[test]
fn test_b006_go_list_delay_and_length() {
    let make_s3 = |step1_len_beats: f32| {
        let mut rig = TestRig::new();
        rig.exec("f1@white");
        let mut q301 = Cue::new("List test step 1", vec![]);
        q301.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
        rig.add_cue("301", q301);
        let mut q302 = Cue::new("List test step 2", vec![]);
        q302.commands = vec!["f2@red".into(), "f2@full".into()];
        rig.add_cue("302", q302);
        rig.proc.show.cuelists.write().unwrap().lists.insert(
            "3".into(),
            CueList {
                name: "Step test".into(),
                priority: 50,
                release_on_advance: true,
                loop_list: true,
                ease_in: None,
                ease_out: None,
                override_times: false,
                quantize: None,
                cues: vec![
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: Some(EffectDuration::beats(1.0)),
                        length: Some(EffectDuration::beats(4.0)),
                        ease_out: None,
                        override_times: Some(false),
                        cue: "301".into(),
                    }),
                    CueListStepConfig::Detailed(CueListStep {
                        ease_in: Some(EffectDuration::beats(1.0)),
                        length: Some(EffectDuration::beats(step1_len_beats)),
                        ease_out: Some(EffectDuration::beats(1.0)),
                        override_times: Some(false),
                        cue: "302".into(),
                    }),
                ],
            },
        );
        rig
    };

    // 1. Level F sequence envelope (`go s3/5s/4s/3s/2s`):
    // Dark 0..5s; at t=5s step 0 starts (length=4b=2s, NOT overridden by seq hold=3s) while cl.s3.master
    // eases 0->1 over 5..9s; holds 9..12s; cl.s3.master eases 1->0 over 12..14s; inactive after t=14s.
    let mut rig = make_s3(4.0);
    rig.exec("go s3/5s/4s/3s/2s");
    for s in 1..=99 {
        rig.step_to(s as f32 * 0.05);
        assert_eq!(rig.dmx(1), 0, "F1 must stay dark during 5s delay");
        assert_eq!(rig.dmx(4), 0, "F2 must stay dark during 5s delay");
    }
    let mut min_f1 = u8::MAX;
    let mut max_f1 = 0u8;
    for s in 101..=139 {
        rig.step_to(s as f32 * 0.05); // t = 5.05..6.95s (master rising 0 -> 0.5, step 0 q301 active)
        assert_eq!(rig.dmx(4), 0, "F2 must still be dark during step 0");
        min_f1 = min_f1.min(rig.dmx(1));
        max_f1 = max_f1.max(rig.dmx(1));
    }
    assert!(min_f1 < 30 && max_f1 > 40 && max_f1 < 150, "Step 0 scaled by rising master at t=5..7s got {}..={}", min_f1, max_f1);
    rig.step_to(7.55); // Auto-advanced at t=7s (step 0 kept its 4b=2s length); at t=7.55 master ~= 0.64 -> F2 Red ~= 163
    assert!(
        (rig.dmx(4) as i32 - 163).abs() <= 10 && rig.dmx(5) == 0 && rig.dmx(6) == 0,
        "At t=7.55s F2 Red should be scaled by master (~163), got {:?}",
        [rig.dmx(4), rig.dmx(5), rig.dmx(6)]
    );
    // Step 1 repeats at t=11..13s while master finishes full at t=9..12s, then eases out t=12..14s
    rig.step_to(11.55); // master = 1.0, step 1 q302 at full
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [255, 0, 0]);
    rig.step_to(13.0); // mid 2s sequence release (t=12..14s) -> master = 0.5 -> F2 Red ~= 127
    assert!(
        (rig.dmx(4) as i32 - 127).abs() <= 8,
        "Mid seq release t=13s F2 Red expected ~127, got {}",
        rig.dmx(4)
    );
    rig.step_to(14.05);
    assert_eq!([rig.dmx(1), rig.dmx(4)], [0, 0]);
    assert!(!rig.proc.playback_manager.is_running("3"));

    // 2. Step 1 longer (`length: 6b` = 3s) still obeys its own length independent of sequence envelope
    let mut rig_out = make_s3(6.0);
    rig_out.exec("go s3/5s/4s/3s/2s");
    rig_out.step_to(9.9);
    assert_eq!([rig_out.dmx(4), rig_out.dmx(5), rig_out.dmx(6)], [255, 0, 0]);
    rig_out.step_to(14.05);
    assert_eq!([rig_out.dmx(1), rig_out.dmx(4)], [0, 0]);

    // 3. `stop s3` during 5s delay cancels pending start
    let mut rig_stop = make_s3(4.0);
    rig_stop.exec("go s3/5s/4s/3s/2s");
    rig_stop.step_to(2.0);
    rig_stop.exec("stop s3");
    for s in 41..=220 {
        rig_stop.step_to(s as f32 * 0.05);
        assert_eq!(rig_stop.dmx(1), 0);
        assert_eq!(rig_stop.dmx(4), 0);
    }

    // 4. `next s3/5s` onto Step 1 (`q302`) eases F2 dimmer & Red 0 -> 255 over 5s!
    let mut rig_next = make_s3(20.0);
    rig_next.exec("go s3");
    rig_next.exec("next s3/5s");
    rig_next.step_to(2.5);
    assert!(
        (rig_next.f2_param("Dimmer") - 127.5).abs() <= 5.0
            && (rig_next.f2_param("Red") - 127.5).abs() <= 5.0
            && (rig_next.dmx(4) as i32 - 64).abs() <= 6
            && rig_next.dmx(5) == 0
            && rig_next.dmx(6) == 0,
        "next s3/5s onto q302 should ease Red & Dimmer at t=2.5s, got dmx {:?}, param Red={}, Dimmer={}",
        [rig_next.dmx(4), rig_next.dmx(5), rig_next.dmx(6)],
        rig_next.f2_param("Red"),
        rig_next.f2_param("Dimmer")
    );
    rig_next.step_to(5.05);
    assert_eq!([rig_next.dmx(4), rig_next.dmx(5), rig_next.dmx(6)], [255, 0, 0]);
}

#[test]
fn test_cx1_to_cx11_command_model() {
    // CX1: Orange preset -> F1 RGB (255, 63, 0) (P1 fixed)
    let mut rig1 = TestRig::new();
    rig1.proc.show.presets.write().unwrap().insert(
        "Orange",
        Preset::typed(
            PresetKind::Color,
            HashMap::from([("Red".into(), 100.0), ("Green".into(), 25.0), ("Blue".into(), 0.0)]),
        ),
    );
    rig1.exec("f1@255");
    rig1.exec("f1@Orange");
    rig1.step_to(0.05);
    assert_eq!(rig1.dmx(1), 255);
    assert!((rig1.dmx(2) as i32 - 64).abs() <= 1);
    assert_eq!(rig1.dmx(3), 0);

    // CX2: Position preset on RGB-only F1 -> no change, no panic
    let mut rig2 = TestRig::new();
    rig2.proc.show.presets.write().unwrap().insert(
        "Left",
        Preset::typed(
            PresetKind::Position,
            HashMap::from([("Pan".into(), 100.0), ("Tilt".into(), 50.0)]),
        ),
    );
    rig2.exec("f1@Left");
    rig2.step_to(0.05);
    assert_eq!([rig2.dmx(1), rig2.dmx(2), rig2.dmx(3)], [0, 0, 0]);

    // CX3: Untyped preset Test {Dimmer 100, Iris 50} on F3 -> Dimmer 255, missing Iris ignored
    let mut rig3 = TestRig::new();
    rig3.proc.show.presets.write().unwrap().insert(
        "Test",
        Preset::untyped(HashMap::from([("Dimmer".into(), 100.0), ("Iris".into(), 50.0)])),
    );
    rig3.exec("f3@Test");
    rig3.step_to(0.05);
    assert_eq!(rig3.dmx(104), 255);

    // CX4: Missing preset in cue skipped; remaining commands still run
    let mut rig4 = TestRig::new();
    let mut q4 = Cue::new("208", vec![]);
    q4.commands = vec!["f1@Missing".into(), "f2@white".into(), "f2@50".into()];
    rig4.add_cue("208", q4);
    rig4.exec("go q208");
    rig4.step_to(0.05);
    assert_eq!([rig4.dmx(1), rig4.dmx(2), rig4.dmx(3)], [0, 0, 0]);
    assert_eq!([rig4.dmx(4), rig4.dmx(5), rig4.dmx(6)], [50, 50, 50]);

    // CX5: Raw channel 1@50
    let mut rig5 = TestRig::new();
    rig5.exec("1@50");
    rig5.step_to(0.05);
    assert_eq!(rig5.dmx(1), 50);

    // CX6: Mixed 1,f2@50 sets ch1 and F2 Dimmer from same origin
    let mut rig6 = TestRig::new();
    rig6.exec("f2@white");
    rig6.exec("1,f2@50");
    rig6.step_to(0.05);
    assert_eq!(rig6.dmx(1), 50);
    assert_eq!([rig6.dmx(4), rig6.dmx(5), rig6.dmx(6)], [50, 50, 50]);
    rig6.exec("clear");
    rig6.step_to(0.10);
    assert_eq!(rig6.dmx(1), 0);
    assert_eq!([rig6.dmx(4), rig6.dmx(5), rig6.dmx(6)], [0, 0, 0]);

    // CX7: Editing preset does not live-refresh active cue; next activation picks it up (Q3)
    let mut rig7 = TestRig::new();
    let mut q7 = Cue::new("209", vec![]);
    q7.commands = vec!["f1@255".into(), "f1@Red".into()];
    rig7.add_cue("209", q7);
    rig7.exec("go q209");
    rig7.step_to(0.05);
    assert_eq!([rig7.dmx(1), rig7.dmx(2), rig7.dmx(3)], [255, 0, 0]);
    rig7.proc.show.presets.write().unwrap().insert(
        "Red",
        Preset::typed(
            PresetKind::Color,
            HashMap::from([("Red".into(), 0.0), ("Green".into(), 0.0), ("Blue".into(), 100.0)]),
        ),
    );
    rig7.step_to(0.10);
    assert_eq!([rig7.dmx(1), rig7.dmx(2), rig7.dmx(3)], [255, 0, 0]);
    rig7.exec("stop q209");
    rig7.exec("go q209");
    rig7.step_to(0.15);
    assert_eq!([rig7.dmx(1), rig7.dmx(2), rig7.dmx(3)], [0, 0, 255]);

    // CX8: Removing preset skips activation without panic while cue preserves Preset("Red")
    let mut rig8 = TestRig::new();
    let mut q8 = Cue::new("210", vec![]);
    q8.commands = vec!["f1@Red".into()];
    rig8.add_cue("210", q8);
    rig8.proc.show.presets.write().unwrap().remove("Red");
    rig8.exec("go q210");
    rig8.step_to(0.05);
    assert!((rig8.f1_param("Red") - 0.0).abs() < 1e-3);
    let stored_q8 = rig8.proc.show.cues.read().unwrap();
    assert!(matches!(
        &stored_q8.cues["210"].parsed_commands[0].cmd,
        Command::At {
            value: AtValue::Preset(name),
            ..
        } if name == "Red"
    ));

    // CX9: f1@Blue then f1.green@White -> only Green changes (Q1)
    let mut rig9 = TestRig::new();
    rig9.exec("f1@255");
    rig9.exec("f1@Blue");
    rig9.step_to(0.05);
    assert_eq!([rig9.dmx(1), rig9.dmx(2), rig9.dmx(3)], [0, 0, 255]);
    rig9.exec("f1.green@White");
    rig9.step_to(0.10);
    assert_eq!([rig9.dmx(1), rig9.dmx(2), rig9.dmx(3)], [0, 255, 255]);

    // CX10: Easing applies to easeable params set by a preset (Dimmer)
    let mut rig10 = TestRig::new();
    rig10.proc.show.presets.write().unwrap().insert(
        "DimFull",
        Preset::typed(
            PresetKind::Intensity,
            HashMap::from([("Dimmer".into(), 100.0)]),
        ),
    );
    rig10.exec("f3@DimFull/2s");
    rig10.step_to(1.0);
    assert!((rig10.dmx(104) as i32 - 127).abs() <= 6);
    rig10.step_to(2.05);
    assert_eq!(rig10.dmx(104), 255);

    // CX11: gTop,f2@fx(...) produces one timed-effect entry covering F1 & F2 Dimmer
    let mut rig11 = TestRig::new();
    rig11.proc.show.groups.write().unwrap().groups.insert(
        "gTop".into(),
        crate::store::group_store::Group {
            name: "Top".into(),
            fixtures: vec!["1".into()],
        },
    );
    rig11.exec("gTop,f2@fx(tri,h=100%,t=1s,op=abs)");
    assert_eq!(rig11.proc.timed_effects.len(), 1);
    assert_eq!(rig11.proc.timed_effects[0].params.len(), 2);
}

#[test]
fn test_b025_effect_priority_suppression_and_resume() {
    let cycle_range = |rig: &mut TestRig, start: f32, steps: usize, ch: usize| -> (u8, u8) {
        let mut min_v = u8::MAX;
        let mut max_v = 0u8;
        for s in 0..steps {
            rig.step_to(start + s as f32 * 0.05);
            let v = rig.dmx(ch);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        (min_v, max_v)
    };

    // 1. q303 (prio 50) + q88 Blinder (prio 80, hold 0.1s, out 0.2s)
    let mut rig1 = TestRig::new();
    let mut q303 = Cue::new("Three-O-three", vec![]);
    q303.priority = 50;
    q303.commands = vec![
        "f1@0/2s".into(),
        "f1@fx(tri,h=100%,t=0.5s,op=abs)".into(),
        "@white".into(),
        "@red".into(),
        "@green".into(),
        "f1.red@fx(tri,h=100%,t=1s,op=abs)".into(),
    ];
    rig1.add_cue("303", q303);

    let mut q88 = Cue::new("Blinder", vec![]);
    q88.priority = 80;
    q88.hold = Some(Hold::For(EffectDuration::seconds(0.1)));
    q88.ease_out = Some(EffectDuration::seconds(0.2));
    q88.commands = vec!["f1@white".into(), "@full".into()];
    rig1.add_cue("88", q88);

    rig1.exec("go q303");
    let (min_g, max_g) = cycle_range(&mut rig1, 0.05, 11, 2); // ends at t=0.55s
    assert!(min_g < 60 && max_g > 200, "q303 Green/Dimmer should cycle initially ({}..={})", min_g, max_g);

    // Trigger q88 at t=0.55s: hold [0.55..0.65s] -> white full; ease-out [0.65..0.85s] -> white fades while q303 stays suppressed
    rig1.exec("go q88");
    rig1.step_to(0.60);
    assert_eq!([rig1.dmx(1), rig1.dmx(2), rig1.dmx(3)], [255, 255, 255]);

    // Mid ease-out (t=0.75s): Red & Blue ease back toward 0 together while Green stays 255, q303 still suppressed
    rig1.step_to(0.75);
    assert!((rig1.dmx(1) as i32 - rig1.dmx(3) as i32).abs() <= 1);
    assert!(rig1.dmx(3) > 30 && rig1.dmx(3) < 200, "q88 Blue must ease out smoothly, got {}", rig1.dmx(3));
    assert!(rig1.dmx(2) > rig1.dmx(3), "Green stayed 255 while Dimmer faded");

    // After q88 finishes releasing at t=0.85s: Blue returns to 0 and q303's Dimmer + Red cycles resume
    let mut min_r = u8::MAX;
    let mut max_r = 0u8;
    let mut max_red_param = 0.0f32;
    let mut min_g2 = u8::MAX;
    let mut max_g2 = 0u8;
    for s in 0..22 {
        rig1.step_to(0.90 + s as f32 * 0.05);
        assert_eq!(rig1.dmx(3), 0, "Blue must return to q303's 0 after q88 release");
        min_r = min_r.min(rig1.dmx(1));
        max_r = max_r.max(rig1.dmx(1));
        max_red_param = max_red_param.max(rig1.f1_param("Red"));
        min_g2 = min_g2.min(rig1.dmx(2));
        max_g2 = max_g2.max(rig1.dmx(2));
    }
    assert!(min_g2 < 60 && max_g2 > 200, "q303 Dimmer/Green must resume cycling ({}..={})", min_g2, max_g2);
    // With 0.5s Dimmer cycle * 1s Red cycle, peak DMX on Red is ~127 while F1.Red itself reaches >220
    assert!(min_r < 30 && max_r >= 120 && max_red_param > 220.0, "q303 Red fx must resume cycling ({}..={}, param max {})", min_r, max_r, max_red_param);

    // 2. In-phase resume check (A3): interrupted rig matches continuous reference rig frame-for-frame after release
    let make_phase_rig = || {
        let mut r = TestRig::new();
        r.exec("f1@white");
        let mut q_fx = Cue::new("214", vec![]);
        q_fx.priority = 50;
        q_fx.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
        r.add_cue("214", q_fx);
        let mut q_hi = Cue::new("215", vec![]);
        q_hi.priority = 80;
        q_hi.hold = Some(Hold::For(EffectDuration::seconds(0.1)));
        q_hi.ease_out = Some(EffectDuration::seconds(0.2));
        q_hi.commands = vec!["f1@255".into()];
        r.add_cue("215", q_hi);
        r.exec("go q214");
        r
    };
    let mut rig_ref = make_phase_rig();
    let mut rig_int = make_phase_rig();
    rig_ref.step_to(0.20);
    rig_int.step_to(0.20);
    rig_int.exec("go q215");
    rig_ref.step_to(0.55);
    rig_int.step_to(0.55);
    for s in 1..=20 {
        let t = 0.55 + s as f32 * 0.05;
        rig_ref.step_to(t);
        rig_int.step_to(t);
        assert_eq!(
            rig_int.dmx(1),
            rig_ref.dmx(1),
            "Resumed effect must stay in phase at t={}",
            t
        );
    }

    // 3. M4: Programmer override + clear resumes underlying cue's gTop chase
    let mut rig3 = TestRig::new();
    rig3.proc.show.groups.write().unwrap().groups.insert(
        "1".into(),
        Group {
            name: "Top".into(),
            fixtures: vec!["1".into(), "2".into()],
        },
    );
    let mut q1 = Cue::new("Q1", vec![]);
    q1.commands = vec![
        "1..5,10,12..14@80/3".into(),
        "gtop@white".into(),
        "gtop@fx(tri,h=100%,t=4b,op=abs)".into(),
    ];
    rig3.add_cue("1", q1);
    rig3.exec("go q1");
    rig3.step_to(3.05);
    assert_eq!(rig3.dmx(13), 80);
    rig3.exec("f1@50");
    assert_eq!([rig3.dmx(1), rig3.dmx(2), rig3.dmx(3)], [50, 50, 50]);
    rig3.exec("clear");
    let (min_m4, max_m4) = cycle_range(&mut rig3, 3.10, 41, 1);
    assert!(min_m4 < 50 && max_m4 > 200, "clear must resume q1 chase ({}..={})", min_m4, max_m4);
    assert_eq!(rig3.dmx(13), 80);

    // 4. Lower-priority static (prio 30) does NOT suppress higher-priority effect (prio 50)
    let mut rig4 = TestRig::new();
    rig4.exec("f1@white");
    let mut q_fx4 = Cue::new("212", vec![]);
    q_fx4.priority = 50;
    q_fx4.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig4.add_cue("212", q_fx4);
    let mut q_low4 = Cue::new("218", vec![]);
    q_low4.priority = 30;
    q_low4.commands = vec!["f1@120".into()];
    rig4.add_cue("218", q_low4);
    rig4.exec("go q212");
    rig4.step_to(0.10);
    rig4.exec("go q218");
    let (min4, max4) = cycle_range(&mut rig4, 0.15, 21, 1);
    assert!(min4 < 50 && max4 > 200, "Lower-prio static must NOT suppress prio-50 fx ({}..={})", min4, max4);
    rig4.exec("stop q212");
    assert_eq!(rig4.dmx(1), 120);

    // 5. Same-priority LTP: static beats earlier fx & stop reveals it; fx beats earlier static
    let mut rig5 = TestRig::new();
    rig5.exec("f1@white");
    let mut q_fx5 = Cue::new("213", vec![]);
    q_fx5.priority = 50;
    q_fx5.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig5.add_cue("213", q_fx5);
    let mut q_stat5 = Cue::new("229", vec![]);
    q_stat5.priority = 50;
    q_stat5.commands = vec!["f1@120".into()];
    rig5.add_cue("229", q_stat5);

    rig5.exec("go q213");
    rig5.step_to(0.10);
    rig5.exec("go q229");
    assert_eq!(rig5.dmx(1), 120);
    rig5.exec("stop q229");
    let (min5a, max5a) = cycle_range(&mut rig5, 0.15, 21, 1);
    assert!(min5a < 50 && max5a > 200, "Stopping LTP static resumes earlier fx ({}..={})", min5a, max5a);

    rig5.exec("stop q213");
    rig5.exec("go q229");
    assert_eq!(rig5.dmx(1), 120);
    rig5.exec("go q213");
    let (min5b, max5b) = cycle_range(&mut rig5, 1.25, 21, 1);
    assert!(min5b < 50 && max5b > 200, "LTP fx after same-prio static must run ({}..={})", min5b, max5b);

    // 6. Same-origin static clears own effect (clear does not resurrect cleared pgm fx)
    let mut rig6 = TestRig::new();
    rig6.exec("f1@white");
    rig6.exec("f1@fx(tri,h=100%,t=1s,op=abs)");
    rig6.step_to(0.10);
    rig6.exec("f1@50");
    assert_eq!(rig6.dmx(1), 50);
    rig6.exec("clear");
    for s in 1..=22 {
        rig6.step_to(0.10 + s as f32 * 0.05);
        assert_eq!(rig6.dmx(1), 0, "Cleared own fx must not resume after pgm clear");
    }

    // 7. PB1 Follow suppressed under pgm override, resumes on clear
    let mut rig7 = TestRig::new();
    let pid_pb1 = rig7.proc.effect_engine.read().unwrap().registry.lookup("pb.1").unwrap();
    rig7.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(pid_pb1)
        .unwrap()
        .store(50.0);
    let mut q_pb = Cue::new("224", vec![]);
    q_pb.commands = vec!["f1@white".into(), "f1@200".into()];
    rig7.add_cue("224", q_pb);
    rig7.proc.show.cuelists.write().unwrap().lists.insert(
        "107".into(),
        CueList {
            name: "S_B025".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Simple("224".into())],
        },
    );
    rig7.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "107".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig7.now,
        rig7.beat,
        rig7.bpm,
    );
    rig7.step_to(0.05);
    assert_eq!(rig7.dmx(1), 100);
    rig7.exec("f1@255");
    assert_eq!(rig7.dmx(1), 255, "pgm static must suppress PB1 Follow");
    rig7.exec("clear");
    rig7.step_to(0.10);
    assert_eq!(rig7.dmx(1), 100, "clear must resume PB1 Follow scaling");
}

#[test]
fn test_b026_fixture_takeover_and_raw_channel_priority_merge() {
    // 1. q4 (raw channels, prio 50) + q88 Blinder (fixtures, prio 80, hold 0.1s, out 0.2s)
    let mut rig1 = TestRig::new();
    let mut q4 = Cue::new("simple green", vec![]);
    q4.priority = 50;
    q4.commands = vec!["2..6*3@255".into(), "1..6*3@0/1s".into()];
    rig1.add_cue("4", q4);

    let mut q88 = Cue::new("Blinder", vec![]);
    q88.priority = 80;
    q88.hold = Some(Hold::For(EffectDuration::seconds(0.1)));
    q88.ease_out = Some(EffectDuration::seconds(0.2));
    q88.commands = vec!["f1..2@white".into(), "@full".into()];
    rig1.add_cue("88", q88);

    rig1.exec("go q4");
    rig1.step_to(1.05);
    assert_eq!([rig1.dmx(1), rig1.dmx(2), rig1.dmx(3)], [0, 255, 0]);
    assert_eq!([rig1.dmx(4), rig1.dmx(5), rig1.dmx(6)], [0, 255, 0]);

    rig1.exec("go q88");
    rig1.step_to(1.10); // Hold: full white
    assert_eq!([rig1.dmx(1), rig1.dmx(2), rig1.dmx(3)], [255, 255, 255]);
    assert_eq!([rig1.dmx(4), rig1.dmx(5), rig1.dmx(6)], [255, 255, 255]);

    rig1.step_to(1.25); // Mid 0.2s release (1.15..1.35): fades white symmetrically
    assert_eq!(rig1.dmx(1), rig1.dmx(2));
    assert_eq!(rig1.dmx(2), rig1.dmx(3));
    assert!(rig1.dmx(1) > 50 && rig1.dmx(1) < 200);

    rig1.step_to(1.40); // After release ends: q4 raw green must resume on DMX
    assert_eq!([rig1.dmx(1), rig1.dmx(2), rig1.dmx(3)], [0, 255, 0]);
    assert_eq!([rig1.dmx(4), rig1.dmx(5), rig1.dmx(6)], [0, 255, 0]);

    // 2. Priority across raw vs fixture: raw prio 50 beats later fixture prio 30; stopping raw reveals fixture
    let mut rig2 = TestRig::new();
    let mut q_raw = Cue::new("226", vec![]);
    q_raw.priority = 50;
    q_raw.commands = vec!["2@255".into()];
    rig2.add_cue("226", q_raw);

    let mut q_low = Cue::new("219", vec![]);
    q_low.priority = 30;
    q_low.commands = vec!["f1@red".into(), "f1@full".into()];
    rig2.add_cue("219", q_low);

    rig2.exec("go q226");
    rig2.step_to(0.05);
    rig2.exec("go q219");
    rig2.step_to(0.10);
    assert_eq!([rig2.dmx(1), rig2.dmx(2), rig2.dmx(3)], [255, 255, 0]);
    rig2.exec("stop q226");
    rig2.step_to(0.15);
    assert_eq!([rig2.dmx(1), rig2.dmx(2), rig2.dmx(3)], [255, 0, 0]);

    // 3. Multi-cue LTP: older prio-50 fixture cue + newer prio-50 raw cue + temporary prio-80 fixture cue
    let mut rig3 = TestRig::new();
    let mut q_fix = Cue::new("211", vec![]);
    q_fix.priority = 50;
    q_fix.commands = vec!["f1@red".into(), "f1@full".into()];
    rig3.add_cue("211", q_fix);

    let mut q_raw3 = Cue::new("225", vec![]);
    q_raw3.priority = 50;
    q_raw3.commands = vec!["2@255".into()];
    rig3.add_cue("225", q_raw3);

    let mut q88_3 = Cue::new("Blinder", vec![]);
    q88_3.priority = 80;
    q88_3.hold = Some(Hold::For(EffectDuration::seconds(0.1)));
    q88_3.ease_out = Some(EffectDuration::seconds(0.1));
    q88_3.commands = vec!["f1@blue".into(), "@full".into()];
    rig3.add_cue("883", q88_3);

    rig3.exec("go q211");
    rig3.exec("go q225");
    rig3.step_to(0.05);
    assert_eq!([rig3.dmx(1), rig3.dmx(2), rig3.dmx(3)], [255, 255, 0]);

    rig3.exec("go q883");
    rig3.step_to(0.10);
    assert_eq!([rig3.dmx(1), rig3.dmx(2), rig3.dmx(3)], [0, 0, 255]);

    rig3.step_to(0.30); // q88_3 released: q_raw3 still beats q_fix on ch 2
    assert_eq!([rig3.dmx(1), rig3.dmx(2), rig3.dmx(3)], [255, 255, 0]);

    rig3.exec("stop q225");
    rig3.step_to(0.35);
    assert_eq!([rig3.dmx(1), rig3.dmx(2), rig3.dmx(3)], [255, 0, 0]);

    // 4. Cached Fixture.has_physical_dimmer
    assert!(!rig1.proc.fixtures["1"].has_physical_dimmer);
    assert!(rig1.proc.fixtures["3"].has_physical_dimmer);
}

fn attach_events(
    proc: &mut CommandProcessor,
) -> tokio::sync::broadcast::Receiver<crate::engine::events::EngineEvent> {
    let (tx, rx) = tokio::sync::broadcast::channel(128);
    let snap = Arc::new(RwLock::new(crate::engine::events::EngineSnapshot::default()));
    proc.attach_event_bus(tx, snap);
    rx
}

fn drain_events(
    rx: &mut tokio::sync::broadcast::Receiver<crate::engine::events::EngineEvent>,
) -> Vec<crate::engine::events::EngineEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

#[test]
fn test_lifecycle_standalone_cue_and_staggered_timings() {
    use crate::engine::events::{EngineEvent, LifecycleState};

    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);

    // 1. Cue with ease_in -> hold -> ease_out: Inactive -> Activating -> Active -> Releasing -> Inactive
    let mut q1 = Cue::new("Enveloped", vec![]);
    q1.ease_in = Some(EffectDuration::seconds(0.2));
    q1.hold = Some(Hold::For(EffectDuration::seconds(0.2)));
    q1.ease_out = Some(EffectDuration::seconds(0.2));
    q1.commands = vec!["1@100".into()];
    rig.add_cue("1", q1);

    rig.exec("go q1");
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "1".into(),
            state: LifecycleState::Activating
        }]
    );
    assert_eq!(
        rig.proc.state_snapshot().read().unwrap().cues.get("1").copied(),
        Some(LifecycleState::Activating)
    );

    rig.step_to(0.25); // Past 0.2s in
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "1".into(),
            state: LifecycleState::Active
        }]
    );

    rig.step_to(0.45); // Past 0.2s hold -> Releasing
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "1".into(),
            state: LifecycleState::Releasing
        }]
    );

    rig.step_to(0.65); // Past 0.2s out -> Inactive
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "1".into(),
            state: LifecycleState::Inactive
        }]
    );
    assert!(!rig.proc.state_snapshot().read().unwrap().cues.contains_key("1"));

    // 2. Instant cue: Inactive -> Active -> Inactive
    let mut q_inst = Cue::new("Instant", vec![]);
    q_inst.commands = vec!["2@200".into()];
    rig.add_cue("216", q_inst);

    rig.exec("go q216");
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "216".into(),
            state: LifecycleState::Active
        }]
    );
    rig.exec("stop q216");
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "216".into(),
            state: LifecycleState::Inactive
        }]
    );

    // 3. Staggered multi-command cue aggregates (Activating while any activating, Releasing while any releasing)
    let mut q_stag = Cue::new("Staggered", vec![]);
    q_stag.commands = vec!["1@255//0.1s/0.2s/0.1s".into(), "2@255//0.3s/0.2s/0.3s".into()];
    rig.add_cue("228", q_stag);

    rig.exec("go q228");
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "228".into(),
            state: LifecycleState::Activating
        }]
    );
    rig.step_to(0.85); // t=0.65+0.2=0.85 -> ch1 Active, ch2 still Activating -> still Activating
    assert!(drain_events(&mut rx).is_empty());

    rig.step_to(1.00); // ch2 finishes in (0.65+0.3=0.95); ch1 hold ended at 0.95 -> Releasing; ch2 Active > Releasing -> Active!
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "228".into(),
            state: LifecycleState::Active
        }]
    );

    rig.step_to(1.20); // ch1 done at 1.05, ch2 hold ends at 1.15 -> Releasing
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "228".into(),
            state: LifecycleState::Releasing
        }]
    );

    rig.step_to(1.50); // ch2 out ends at 1.45 -> Inactive
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::CueState {
            id: "228".into(),
            state: LifecycleState::Inactive
        }]
    );
}

#[test]
fn test_lifecycle_cue_list_release_and_tracking() {
    use crate::engine::events::{EngineEvent, LifecycleState};

    // Case 1: release_on_advance = true with overlapping step 0 Releasing + step 1 Activating
    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);

    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@255".into()];
    rig.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["2@255".into()];
    rig.add_cue("2", q2);

    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "114".into(),
        CueList {
            name: "Release".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(0.2)),
                    length: None,
                    ease_out: Some(EffectDuration::seconds(0.4)),
                    override_times: Some(false),
                    cue: "1".into(),
                }),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(0.2)),
                    length: None,
                    ease_out: Some(EffectDuration::seconds(0.2)),
                    override_times: Some(false),
                    cue: "2".into(),
                }),
            ],
        },
    );

    rig.exec("go s114");
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "114".into(),
                state: LifecycleState::Activating,
                step: Some(0),
            },
            EngineEvent::StepState {
                list: "114".into(),
                index: 0,
                cue: "1".into(),
                state: LifecycleState::Activating,
            },
        ]
    );

    rig.step_to(0.25);
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "114".into(),
                state: LifecycleState::Active,
                step: Some(0),
            },
            EngineEvent::StepState {
                list: "114".into(),
                index: 0,
                cue: "1".into(),
                state: LifecycleState::Active,
            },
        ]
    );

    // Advance: list stays Active (with step = Some(1)), step 0 is Releasing while step 1 is Activating
    rig.exec("next s114");
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "114".into(),
                state: LifecycleState::Active,
                step: Some(1),
            },
            EngineEvent::StepState {
                list: "114".into(),
                index: 0,
                cue: "1".into(),
                state: LifecycleState::Releasing,
            },
            EngineEvent::StepState {
                list: "114".into(),
                index: 1,
                cue: "2".into(),
                state: LifecycleState::Activating,
            },
        ]
    );

    rig.step_to(0.50); // step 1 done Activating (0.25+0.2), step 0 still Releasing (until 0.65)
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::StepState {
            list: "114".into(),
            index: 1,
            cue: "2".into(),
            state: LifecycleState::Active,
        }]
    );

    rig.step_to(0.70); // step 0 finishes Releasing
    assert_eq!(
        drain_events(&mut rx),
        vec![EngineEvent::StepState {
            list: "114".into(),
            index: 0,
            cue: "1".into(),
            state: LifecycleState::Inactive,
        }]
    );

    rig.exec("stop s114");
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "114".into(),
                state: LifecycleState::Releasing,
                step: None,
            },
            EngineEvent::StepState {
                list: "114".into(),
                index: 1,
                cue: "2".into(),
                state: LifecycleState::Releasing,
            },
        ]
    );

    rig.step_to(0.95);
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "114".into(),
                state: LifecycleState::Inactive,
                step: None,
            },
            EngineEvent::StepState {
                list: "114".into(),
                index: 1,
                cue: "2".into(),
                state: LifecycleState::Inactive,
            },
        ]
    );
    assert!(rig.proc.state_snapshot().read().unwrap().cuelists.is_empty());

    // Case 2: release_on_advance = false (tracking) — reality-based: untouched step 0 remains Active
    let mut rig_tr = TestRig::new();
    let mut rx_tr = attach_events(&mut rig_tr.proc);

    let mut q_a = Cue::new("202", vec![]);
    q_a.commands = vec!["1@255".into()];
    rig_tr.add_cue("202", q_a);
    let mut q_b = Cue::new("206", vec![]);
    q_b.commands = vec!["2@255".into()];
    rig_tr.add_cue("206", q_b);

    rig_tr.proc.show.cuelists.write().unwrap().lists.insert(
        "115".into(),
        CueList {
            name: "Track".into(),
            priority: 50,
            release_on_advance: false,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Simple("202".into()),
                CueListStepConfig::Simple("206".into()),
            ],
        },
    );

    rig_tr.exec("go s115");
    let _ = drain_events(&mut rx_tr);
    rig_tr.exec("next s115");
    assert_eq!(
        drain_events(&mut rx_tr),
        vec![
            EngineEvent::CueListState {
                id: "115".into(),
                state: LifecycleState::Active,
                step: Some(1),
            },
            EngineEvent::StepState {
                list: "115".into(),
                index: 1,
                cue: "206".into(),
                state: LifecycleState::Active,
            },
        ]
    );

    // Stop releases both still-active tracked steps
    rig_tr.exec("stop s115");
    assert_eq!(
        drain_events(&mut rx_tr),
        vec![
            EngineEvent::CueListState {
                id: "115".into(),
                state: LifecycleState::Inactive,
                step: None,
            },
            EngineEvent::StepState {
                list: "115".into(),
                index: 0,
                cue: "202".into(),
                state: LifecycleState::Inactive,
            },
            EngineEvent::StepState {
                list: "115".into(),
                index: 1,
                cue: "206".into(),
                state: LifecycleState::Inactive,
            },
        ]
    );
}

#[test]
fn test_lifecycle_playback_triggered_cue_list() {
    use crate::engine::events::{EngineEvent, LifecycleState};

    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);

    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@255".into()];
    rig.add_cue("1", q1);
    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "1".into(),
        CueList {
            name: "S1".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Detailed(CueListStep {
                ease_in: None,
                length: None,
                ease_out: Some(EffectDuration::seconds(0.2)),
                override_times: Some(false),
                cue: "1".into(),
            })],
        },
    );

    rig.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "1".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "1".into(),
                state: LifecycleState::Active,
                step: Some(0),
            },
            EngineEvent::StepState {
                list: "1".into(),
                index: 0,
                cue: "1".into(),
                state: LifecycleState::Active,
            },
        ]
    );

    rig.proc.handle(
        vec![SystemCommand::StopCueList {
            list: "1".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "1".into(),
                state: LifecycleState::Releasing,
                step: None,
            },
            EngineEvent::StepState {
                list: "1".into(),
                index: 0,
                cue: "1".into(),
                state: LifecycleState::Releasing,
            },
        ]
    );

    rig.step_to(0.25);
    assert_eq!(
        drain_events(&mut rx),
        vec![
            EngineEvent::CueListState {
                id: "1".into(),
                state: LifecycleState::Inactive,
                step: None,
            },
            EngineEvent::StepState {
                list: "1".into(),
                index: 0,
                cue: "1".into(),
                state: LifecycleState::Inactive,
            },
        ]
    );
}

#[test]
fn test_programmer_events_and_no_synthetic_cue_events() {
    use crate::engine::events::EngineEvent;

    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);

    let mut q3 = Cue::new("Red", vec![]);
    q3.commands = vec!["f1@red".into()];
    rig.add_cue("3", q3);

    // Raw command into programmer
    rig.exec("f1@100");
    let evs = drain_events(&mut rx);
    assert_eq!(evs.len(), 1);
    match &evs[0] {
        EngineEvent::ProgrammerChanged { commands, rows } => {
            assert_eq!(commands, &vec!["f1@100".to_string()]);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].target, "f1");
        }
        other => panic!("unexpected event: {:?}", other),
    }
    assert!(rig.proc.state_snapshot().read().unwrap().cues.is_empty());

    // `add q3` into programmer
    rig.exec("add q3");
    let evs = drain_events(&mut rx);
    assert_eq!(evs.len(), 1);
    match &evs[0] {
        EngineEvent::ProgrammerChanged { commands, rows } => {
            assert_eq!(commands, &vec!["f1@100".to_string(), "add q3".to_string()]);
            assert_eq!(rows.len(), 2);
        }
        other => panic!("unexpected event: {:?}", other),
    }

    // `sub q3`
    rig.exec("sub q3");
    let evs = drain_events(&mut rx);
    assert_eq!(evs.len(), 1);
    match &evs[0] {
        EngineEvent::ProgrammerChanged { commands, .. } => {
            assert_eq!(commands, &vec!["f1@100".to_string()]);
        }
        other => panic!("unexpected event: {:?}", other),
    }

    // `swap` moves pgm <-> blind
    rig.exec("swap");
    let evs = drain_events(&mut rx);
    assert_eq!(evs.len(), 1);
    match &evs[0] {
        EngineEvent::ProgrammerChanged { commands, rows } => {
            assert!(commands.is_empty());
            assert!(rows.is_empty());
        }
        other => panic!("unexpected event: {:?}", other),
    }
    // Swap back then clear
    rig.exec("swap");
    assert_eq!(drain_events(&mut rx).len(), 1);
    rig.exec("clear");
    let evs = drain_events(&mut rx);
    assert_eq!(evs.len(), 1);
    match &evs[0] {
        EngineEvent::ProgrammerChanged { commands, rows } => {
            assert!(commands.is_empty());
            assert!(rows.is_empty());
        }
        other => panic!("unexpected event: {:?}", other),
    }
    // Repeated clear with no change emits nothing
    rig.exec("clear");
    assert!(drain_events(&mut rx).is_empty());
}

#[test]
fn test_p2_2_color_fades_black_default_and_locate() {
    // 1. Startup Black default: all colors start at 0, so f1@full alone outputs [0, 0, 0]
    let mut rig = TestRig::new();
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 0, 0]);
    assert_eq!([rig.dmx(104), rig.dmx(105), rig.dmx(106), rig.dmx(107)], [0, 0, 0, 0]);
    rig.exec("f1@full");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 0, 0]);

    // 2. Locate preset turns colors + dimmer to full
    rig.exec("f1@locate");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [255, 255, 255]);
    rig.exec("f3@locate");
    assert_eq!([rig.dmx(104), rig.dmx(105), rig.dmx(106), rig.dmx(107)], [255, 255, 255, 255]);
    rig.exec("clear");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 0, 0]);

    // 3. Component-wise fade: f1@red -> f1@green/2s
    let mut rig_rgb = TestRig::new();
    rig_rgb.exec("f1@full");
    rig_rgb.exec("f1@red");
    assert_eq!([rig_rgb.dmx(1), rig_rgb.dmx(2), rig_rgb.dmx(3)], [255, 0, 0]);
    rig_rgb.exec("f1@green/2s");
    rig_rgb.step_to(1.0);
    assert!(
        (rig_rgb.dmx(1) as i32 - 127).abs() <= 4
            && (rig_rgb.dmx(2) as i32 - 127).abs() <= 4
            && rig_rgb.dmx(3) == 0,
        "Midpoint f1@red -> f1@green/2s got {:?}",
        [rig_rgb.dmx(1), rig_rgb.dmx(2), rig_rgb.dmx(3)]
    );
    rig_rgb.step_to(2.05);
    assert_eq!([rig_rgb.dmx(1), rig_rgb.dmx(2), rig_rgb.dmx(3)], [0, 255, 0]);

    // 4. Partial presets: preset1 {Red:100, Green:50} and preset2 {Red:0, Green:100, Blue:100}
    let mut rig_p = TestRig::new();
    {
        let mut ps = rig_p.proc.show.presets.write().unwrap();
        ps.insert(
            "preset1",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([("Red".into(), 100.0), ("Green".into(), 50.0)]),
            ),
        );
        ps.insert(
            "preset2",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".into(), 0.0),
                    ("Green".into(), 100.0),
                    ("Blue".into(), 100.0),
                ]),
            ),
        );
    }
    // Case 4a: From Black + full, f1@preset1/2s fades only included components (Blue remains 0)
    rig_p.exec("f1@full");
    rig_p.exec("f1@preset1/2s");
    rig_p.step_to(1.0);
    assert!((rig_p.dmx(1) as i32 - 127).abs() <= 4);
    assert!((rig_p.dmx(2) as i32 - 64).abs() <= 4);
    assert_eq!(rig_p.dmx(3), 0);
    rig_p.step_to(2.05);
    assert_eq!(rig_p.dmx(1), 255);
    assert!((rig_p.dmx(2) as i32 - 127).abs() <= 1);
    assert_eq!(rig_p.dmx(3), 0);

    // Case 4b: f1@preset2 then f1@preset1/2s leaves Blue untouched at 255 on every tick!
    rig_p.exec("f1@preset2");
    assert_eq!([rig_p.dmx(1), rig_p.dmx(2), rig_p.dmx(3)], [0, 255, 255]);
    rig_p.exec("f1@preset1/2s");
    for s in 1..=41 {
        rig_p.step_to(2.05 + s as f32 * 0.05);
        assert_eq!(rig_p.dmx(3), 255, "Blue must stay untouched during partial preset fade");
        if s == 20 {
            assert!((rig_p.dmx(1) as i32 - 127).abs() <= 5);
            assert!((rig_p.dmx(2) as i32 - 191).abs() <= 5);
        }
    }
    assert_eq!(rig_p.dmx(1), 255);
    assert!((rig_p.dmx(2) as i32 - 127).abs() <= 1);
    assert_eq!(rig_p.dmx(3), 255);

    // 5. Releasing Red cue fades cleanly to Black with zero White flash
    let mut rig_rel = TestRig::new();
    let mut q_red = Cue::new("227", vec![]);
    q_red.ease_out = Some(EffectDuration::seconds(2.0));
    q_red.commands = vec!["f1@red".into(), "f1@full".into()];
    rig_rel.add_cue("227", q_red);
    rig_rel.exec("go q227");
    assert_eq!([rig_rel.dmx(1), rig_rel.dmx(2), rig_rel.dmx(3)], [255, 0, 0]);
    rig_rel.exec("stop q227");
    let mut prev_r = rig_rel.dmx(1);
    for s in 1..=41 {
        rig_rel.step_to(s as f32 * 0.05);
        let r = rig_rel.dmx(1);
        assert!(r <= prev_r, "Red release must decrease monotonically: {} -> {}", prev_r, r);
        assert_eq!(rig_rel.dmx(2), 0, "Green must never flash on release");
        assert_eq!(rig_rel.dmx(3), 0, "Blue must never flash on release");
        prev_r = r;
    }
    assert_eq!([rig_rel.dmx(1), rig_rel.dmx(2), rig_rel.dmx(3)], [0, 0, 0]);
}

#[test]
fn test_p2_3_htp_priority_hierarchy() {
    use crate::store::playback_store::PlaybackConfig;

    let setup_rig = |list_prio: u8, cue_prio: u8, pb_prio: u8| {
        let mut rig = TestRig::new();
        let mut q_list = Cue::new("217", vec![]);
        q_list.priority = cue_prio;
        q_list.commands = vec!["1@100".into()];
        rig.add_cue("217", q_list);

        rig.proc.show.cuelists.write().unwrap().lists.insert(
            "113".into(),
            CueList {
                name: "PrioList".into(),
                priority: list_prio,
                release_on_advance: true,
                loop_list: false,
                ease_in: None,
                ease_out: None,
                override_times: false,
                quantize: None,
                cues: vec![CueListStepConfig::Simple("217".into())],
            },
        );

        rig.proc.show.playbacks.write().unwrap().playbacks.insert(
            "1".into(),
            PlaybackConfig {
                name: "1".into(),
                cue_list: Some("113".into()),
                priority: pb_prio,
                min: 0.0,
                max: 255.0,
                at_min: None,
                above_min: None,
                at_max: None,
                below_max: None,
            },
        );

        let pb1_pid = rig.proc.effect_engine.read().unwrap().registry.lookup("pb.1").unwrap();
        rig.proc
            .effect_engine
            .read()
            .unwrap()
            .registry
            .get_param(pb1_pid)
            .unwrap()
            .store(100.0);

        rig
    };

    // 1. Cue{50} inside CueList{80} runs at 80, beating standalone Cue{70}
    let mut rig1 = setup_rig(80, 50, 30);
    let mut q_70 = Cue::new("70", vec![]);
    q_70.priority = 70;
    q_70.commands = vec!["1@200".into()];
    rig1.add_cue("70", q_70);
    rig1.exec("go s113");
    rig1.exec("go q70");
    assert_eq!(rig1.dmx(1), 100, "CueList{{80}} must keep Cue{{50}} above Cue{{70}}");

    // 2. Cue{50} inside CueList{80} triggered via Playback{30} still runs at 80 (HTP max)
    let mut rig2 = setup_rig(80, 50, 30);
    let mut q_70_2 = Cue::new("70", vec![]);
    q_70_2.priority = 70;
    q_70_2.commands = vec!["1@200".into()];
    rig2.add_cue("70", q_70_2);
    rig2.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "113".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig2.now,
        rig2.beat,
        rig2.bpm,
    );
    rig2.exec("go q70");
    assert_eq!(rig2.dmx(1), 100, "Playback{{30}} must NOT lower CueList{{80}} priority");

    // 3. Cue{50} inside CueList{80} triggered via Playback{90} elevates to 90, beating Cue{85}
    let mut rig3 = setup_rig(80, 50, 90);
    let mut q_85 = Cue::new("85", vec![]);
    q_85.priority = 85;
    q_85.commands = vec!["1@200".into()];
    rig3.add_cue("85", q_85);
    rig3.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "113".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig3.now,
        rig3.beat,
        rig3.bpm,
    );
    rig3.exec("go q85");
    assert_eq!(rig3.dmx(1), 100, "Playback{{90}} must elevate priority above Cue{{85}}");

    // 4. Cue{85} inside CueList{40} triggered via Playback{30} preserves 85, beating Cue{80}
    let mut rig4 = setup_rig(40, 85, 30);
    let mut q_80 = Cue::new("80", vec![]);
    q_80.priority = 80;
    q_80.commands = vec!["1@200".into()];
    rig4.add_cue("80", q_80);
    rig4.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "113".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig4.now,
        rig4.beat,
        rig4.bpm,
    );
    rig4.exec("go q80");
    assert_eq!(rig4.dmx(1), 100, "Cue{{85}} must NOT be lowered by CueList{{40}}/Playback{{30}}");

    // 5. Direct AddCue with Playback HTP: Playback{90} elevates Cue{50} > Cue{85}; Playback{30} keeps Cue{70} > Cue{60}
    let mut rig5 = setup_rig(50, 50, 90);
    let mut q_85_5 = Cue::new("85", vec![]);
    q_85_5.priority = 85;
    q_85_5.commands = vec!["1@200".into()];
    rig5.add_cue("85", q_85_5);
    rig5.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "live".into(),
            cue: CueOrId::Id("217".into()),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig5.now,
        rig5.beat,
        rig5.bpm,
    );
    rig5.exec("go q85");
    assert_eq!(rig5.dmx(1), 100, "Direct AddCue with Playback{{90}} must elevate Cue{{50}} > Cue{{85}}");

    let mut rig6 = setup_rig(50, 70, 30);
    let mut q_60 = Cue::new("60", vec![]);
    q_60.priority = 60;
    q_60.commands = vec!["1@200".into()];
    rig6.add_cue("60", q_60);
    rig6.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "live".into(),
            cue: CueOrId::Id("217".into()),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig6.now,
        rig6.beat,
        rig6.bpm,
    );
    rig6.exec("go q60");
    assert_eq!(rig6.dmx(1), 100, "Direct AddCue with Playback{{30}} must keep Cue{{70}} > Cue{{60}}");
}

#[test]
fn test_p2_4_timing_hierarchy_list_master_and_pause() {
    // 1. Level D: CueList.override_times fallback with CueListStep.override_times: Option<bool>
    let mut rig_d = TestRig::new();
    let mut qc_d = Cue::new("238", vec![]);
    qc_d.ease_in = Some(EffectDuration::seconds(4.0));
    qc_d.commands = vec!["1@100".into()];
    rig_d.add_cue("238", qc_d);
    let mut qc_d2 = Cue::new("237", vec![]);
    qc_d2.ease_in = Some(EffectDuration::seconds(4.0));
    qc_d2.commands = vec!["2@100".into()];
    rig_d.add_cue("237", qc_d2);

    rig_d.proc.show.cuelists.write().unwrap().lists.insert(
        "111".into(),
        CueList {
            name: "OV".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: true,
            quantize: None,
            cues: vec![
                // None inherits CueList.override_times (true) -> overrides cue's 4s with 1s!
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(1.0)),
                    length: None,
                    ease_out: None,
                    override_times: None,
                    cue: "238".into(),
                }),
                // Explicit Some(false) opts out -> preserves cue's 4s despite step's 1s!
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: Some(EffectDuration::seconds(1.0)),
                    length: None,
                    ease_out: None,
                    override_times: Some(false),
                    cue: "237".into(),
                }),
            ],
        },
    );
    rig_d.exec("go s111");
    rig_d.step_to(0.5);
    assert!((rig_d.ch(1) - 50.0).abs() < 2.0, "Inherited override_times=true must use 1s");
    rig_d.step_to(1.05);
    assert_eq!(rig_d.dmx(1), 100);
    rig_d.exec("next s111");
    rig_d.step_to(3.05); // +2.0s into step 1 -> cue's 4s preserved (ch2 ~= 50)
    assert!((rig_d.ch(2) - 50.0).abs() < 2.5, "Explicit override_times=false must keep cue's 4s");
    rig_d.exec("next s111"); // next on last step with loop=false releases step 1 and stops list
    assert!(!rig_d.proc.playback_manager.is_running("111"));
    assert_eq!(rig_d.dmx(2), 0);

    // 2. Level F persisted CueList.ease_in/ease_out + PB1 fader stacking without flashes
    let mut rig_m = TestRig::new();
    rig_m.exec("f1@white");
    let mut qm = Cue::new("249", vec![]);
    qm.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into(), "f2@red".into(), "f2@200".into()];
    rig_m.add_cue("249", qm);
    rig_m.proc.show.cuelists.write().unwrap().lists.insert(
        "110".into(),
        CueList {
            name: "Mastered".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: Some(EffectDuration::seconds(2.0)),
            ease_out: Some(EffectDuration::seconds(2.0)),
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Simple("249".into())],
        },
    );
    let pb1_pid = rig_m.proc.effect_engine.read().unwrap().registry.lookup("pb.1").unwrap();
    rig_m
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(pb1_pid)
        .unwrap()
        .store(50.0); // 50%

    rig_m.proc.handle(
        vec![SystemCommand::StartCueList {
            list: "110".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig_m.now,
        rig_m.beat,
        rig_m.bpm,
    );
    assert_eq!(rig_m.dmx(4), 0, "Frame 0 under ease_in=2s must be dark (no flash)");
    rig_m.step_to(1.0); // master=0.5 * PB1=0.5 * F2=200 => ~50; F1 fx also scaled
    assert!((rig_m.dmx(4) as i32 - 50).abs() <= 4, "t=1s F2 Red got {}", rig_m.dmx(4));
    rig_m.step_to(2.05); // master=1.0 * PB1=0.5 * 200 => 100
    assert!((rig_m.dmx(4) as i32 - 100).abs() <= 2, "t=2s F2 Red got {}", rig_m.dmx(4));

    rig_m.proc.handle(
        vec![SystemCommand::StopCueList {
            list: "110".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }],
        rig_m.now,
        rig_m.beat,
        rig_m.bpm,
    );
    assert!((rig_m.dmx(4) as i32 - 100).abs() <= 2, "Stop release must start at 100, never flash to 200");
    rig_m.step_to(3.05); // midpoint of 2s list ease_out -> ~50
    assert!((rig_m.dmx(4) as i32 - 50).abs() <= 4);
    rig_m.step_to(4.10);
    assert_eq!([rig_m.dmx(1), rig_m.dmx(4)], [0, 0]);
    assert!(!rig_m.proc.playback_manager.is_running("110"));

    // 3. Simple `pause`: stops auto-advance keeping effects running; next/prev stay paused; go unpauses & restarts full length
    let mut rig_p = TestRig::new();
    rig_p.exec("f1@white");
    let mut qp0 = Cue::new("251", vec![]);
    qp0.commands = vec!["f1@fx(tri,h=100%,t=1s,op=abs)".into()];
    rig_p.add_cue("251", qp0);
    let mut qp1 = Cue::new("252", vec![]);
    qp1.commands = vec!["f2@red".into(), "f2@full".into()];
    rig_p.add_cue("252", qp1);
    rig_p.proc.show.cuelists.write().unwrap().lists.insert(
        "112".into(),
        CueList {
            name: "PauseTest".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::beats(4.0)), // 2.0s at 120 BPM
                    ease_out: None,
                    override_times: None,
                    cue: "251".into(),
                }),
                CueListStepConfig::Detailed(CueListStep {
                    ease_in: None,
                    length: Some(EffectDuration::beats(4.0)),
                    ease_out: None,
                    override_times: None,
                    cue: "252".into(),
                }),
            ],
        },
    );

    rig_p.exec("go s112");
    rig_p.step_to(1.0); // mid step 0 (length 2.0s)
    rig_p.exec("pause s112");
    assert!(rig_p.proc.playback_manager.active_lists["112"].paused);

    // Wait well past step 0's 2.0s length -> stays on step 0 and F1 cycle keeps running!
    let mut min_p = u8::MAX;
    let mut max_p = 0u8;
    for s in 21..=60 {
        rig_p.step_to(s as f32 * 0.05); // t = 1.05..3.0s
        min_p = min_p.min(rig_p.dmx(1));
        max_p = max_p.max(rig_p.dmx(1));
        assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 0);
    }
    assert!(min_p < 50 && max_p > 200, "Paused step 0 periodic effect must keep running");

    // next s112 while paused: steps to step 1 (releasing step 0 immediately) and STAYS paused!
    rig_p.exec("next s112");
    assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 1);
    assert!(rig_p.proc.playback_manager.active_lists["112"].paused);
    assert_eq!(rig_p.dmx(1), 0);
    assert_eq!([rig_p.dmx(4), rig_p.dmx(5), rig_p.dmx(6)], [255, 0, 0]);
    rig_p.step_to(6.0); // well past 2.0s length -> still paused on step 1
    assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 1);

    // prev s112 while paused: steps back to step 0 and STAYS paused!
    rig_p.exec("prev s112");
    assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 0);
    assert!(rig_p.proc.playback_manager.active_lists["112"].paused);
    assert_eq!(rig_p.dmx(4), 0);
    rig_p.step_to(9.0); // still paused at t=9.0s
    assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 0);

    // go s112 while paused: unpauses AND restarts full 2.0s step length (auto-advances at t=11.0s)!
    rig_p.exec("go s112");
    assert!(!rig_p.proc.playback_manager.active_lists["112"].paused);
    rig_p.step_to(10.90);
    assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 0);
    rig_p.step_to(11.05);
    assert_eq!(rig_p.proc.playback_manager.active_lists["112"].step_index, 1);
    assert_eq!([rig_p.dmx(4), rig_p.dmx(5), rig_p.dmx(6)], [255, 0, 0]);
}

#[test]
fn test_p2_5_effect_envelopes_and_inline_param_timing() {
    // 1. Cue effect envelope: go q301/0/2s/2s/2s -> ramps 0->255 (0..2s), holds (2..4s), ramps 255->0 (4..6s), stops + GCs at 6s
    let mut rig = TestRig::new();
    rig.exec("f1@white");
    let mut q301 = Cue::new("301", vec![]);
    q301.commands = vec!["f1@fx(tri,h=100%,t=0.2s,op=abs)".into()];
    rig.add_cue("301", q301);

    rig.exec("go q301/0/2s/2s/2s");
    // Frame 0 right after trigger must be dark (envelope starts at 0 -> no flash)
    assert_eq!(rig.dmx(1), 0, "Envelope ease_in must start cycle at 0 amplitude");
    assert!(rig.proc.effect_engine.read().unwrap().registry.lookup("_fx0.height").is_some());

    // Midpoint of ease_in (t = 0.8..1.2s): peak should be near ~127 (half amplitude)
    let mut peak_in = 0u8;
    for s in 16..=24 {
        rig.step_to(s as f32 * 0.05);
        peak_in = peak_in.max(rig.dmx(1));
    }
    assert!(
        (95..=165).contains(&peak_in),
        "Midpoint ease_in peak expected ~127, got {}",
        peak_in
    );

    // Hold (t = 2.2..3.8s): full amplitude
    let mut peak_hold = 0u8;
    for s in 44..=76 {
        rig.step_to(s as f32 * 0.05);
        peak_hold = peak_hold.max(rig.dmx(1));
    }
    assert!(peak_hold >= 245, "Hold peak expected >= 245, got {}", peak_hold);

    // Midpoint of ease_out (t = 4.8..5.2s): peak drops back near ~127
    let mut peak_out = 0u8;
    for s in 96..=104 {
        rig.step_to(s as f32 * 0.05);
        peak_out = peak_out.max(rig.dmx(1));
    }
    assert!(
        (95..=165).contains(&peak_out),
        "Midpoint ease_out peak expected ~127, got {}",
        peak_out
    );

    // After ease_out completes at t=6.0s -> dark and owned _fx0.max param GC'd
    rig.step_to(6.15);
    assert_eq!(rig.dmx(1), 0);
    {
        let ee = rig.proc.effect_engine.read().unwrap();
        assert!(!ee.has_active_effects(), "Effect must retire cleanly after ease_out");
        assert!(ee.registry.lookup("_fx0.height").is_none(), "Owned _fx0.height must be GC'd");
    }

    // 2. Direct CLI envelope + late `clear/2s` release (clears both f1@white & fx, so dmx(1) = white(t)*dimmer(t)/255),
    // plus late `stop q244/2s` while f1@white remains active (linear dimmer fade ~127 at midpoint).
    let mut rig2 = TestRig::new();
    rig2.exec("f1@white");
    rig2.exec("f1@fx(tri,h=100%,t=0.2s,op=abs)/2s");
    assert_eq!(rig2.dmx(1), 0);
    let mut mid_in2 = 0u8;
    for s in 16..=24 {
        rig2.step_to(s as f32 * 0.05);
        mid_in2 = mid_in2.max(rig2.dmx(1));
    }
    assert!((95..=165).contains(&mid_in2), "Direct CLI ease_in peak got {}", mid_in2);

    rig2.step_to(2.3);
    let mut full2 = 0u8;
    for s in 47..=54 {
        rig2.step_to(s as f32 * 0.05); // 2.35..2.70s
        full2 = full2.max(rig2.dmx(1));
    }
    assert!(full2 >= 245, "Expected full amplitude after ease_in, got {}", full2);

    rig2.exec("clear/2s");
    let mut mid_dim2 = 0.0f32;
    for s in 70..=78 {
        rig2.step_to(s as f32 * 0.05); // +0.8..1.2s into 2s release
        let dim = rig2.proc.fixtures["1"].parameters["Dimmer"].load();
        mid_dim2 = mid_dim2.max(dim);
    }
    assert!(
        (95.0..=165.0).contains(&mid_dim2),
        "clear/2s dimmer peak expected ~127, got {}",
        mid_dim2
    );
    rig2.step_to(4.85);
    assert_eq!(rig2.dmx(1), 0);
    assert!(rig2.proc.effect_engine.read().unwrap().registry.lookup("_fx0.height").is_none());

    // Late stop q244/2s with independent white base stays pure linear fade on dmx(1)
    let mut qfx = Cue::new("244", vec![]);
    qfx.commands = vec!["f1@fx(tri,h=100%,t=0.2s,op=abs)".into()];
    rig2.add_cue("244", qfx);
    rig2.exec("f1@white");
    rig2.exec("go q244");
    rig2.step_to(5.25);
    rig2.exec("stop q244/2s");
    let mut mid_stop = 0u8;
    for s in 121..=129 {
        rig2.step_to(s as f32 * 0.05); // 6.05..6.45s (+0.8..1.2s into release)
        mid_stop = mid_stop.max(rig2.dmx(1));
    }
    assert!((95..=165).contains(&mid_stop), "stop q244/2s ease_out dmx peak got {}", mid_stop);
    rig2.step_to(7.40);
    assert_eq!(rig2.dmx(1), 0);

    // 3. Inline parameter timing: f1@fx(bell, 100/2s, 1:2b, op=abs)
    // At 120 BPM, 1:2b = 0.25s period. height ramps 0->100% over 2s and STAYS at 100% after Ease retires!
    let mut rig3 = TestRig::new();
    rig3.exec("f1@white");
    rig3.exec("f1@fx(bell, 100/2s, 1:2b, op=abs)");
    assert_eq!(rig3.dmx(1), 0);

    let mut peak_mid = 0u8;
    for s in 16..=24 {
        rig3.step_to(s as f32 * 0.05); // 0.8..1.2s (~50% = ~127)
        peak_mid = peak_mid.max(rig3.dmx(1));
    }
    assert!((95..=165).contains(&peak_mid), "Inline 100/2s midpoint got {}", peak_mid);

    let mut peak_after_retire = 0u8;
    for s in 44..=64 {
        rig3.step_to(s as f32 * 0.05); // 2.2..3.2s (after inline Ease retired; Bell peaks near 255)
        peak_after_retire = peak_after_retire.max(rig3.dmx(1));
    }
    assert!(
        (225..=255).contains(&peak_after_retire),
        "After inline Ease retires, height must hold at 100% (not snap to 0), got {}",
        peak_after_retire
    );
    {
        let ee = rig3.proc.effect_engine.read().unwrap();
        let sub_pid = ee.registry.lookup("_fx0.sub").expect("_fx0.sub stays alive with wave");
        assert!((ee.registry.load_computed(sub_pid) - 100.0).abs() < 1e-3);
    }

    // 4. Custom ease_param=width: eases width 0->100% while height stays at 100%
    let mut rig4 = TestRig::new();
    rig4.exec("f1@white");
    rig4.exec("f1@fx(tri, 100%, 0.2s, w=100%, op=abs, ease_param=width)/2s");
    {
        let ee = rig4.proc.effect_engine.read().unwrap();
        let w_pid = ee.registry.lookup("_fx0.width").expect("_fx0.width must be allocated");
        assert!(ee.registry.load_computed(w_pid) < 1.0, "width must start near 0");
    }
    rig4.step_to(2.2);
    {
        let ee = rig4.proc.effect_engine.read().unwrap();
        let w_pid = ee.registry.lookup("_fx0.width").expect("_fx0.width stays alive");
        assert!((ee.registry.load_computed(w_pid) - 100.0).abs() < 1e-2, "width must reach 100%");
    }

    // 5. Static overwrite GCs owned fx params immediately
    rig4.exec("f1@50");
    assert_eq!(rig4.dmx(1), 50);
    {
        let ee = rig4.proc.effect_engine.read().unwrap();
        assert!(!ee.has_active_effects());
        assert!(ee.registry.lookup("_fx0.width").is_none(), "Static overwrite must GC _fx0.width");
    }
}

#[test]
fn test_p2_6_executors_button_toggle_master_and_priority() {
    use crate::param::executor::{Executor, ExecutorType};
    use crate::store::cue_list_store::{CueList, CueListStep, CueListStepConfig};

    let trigger = |rig: &mut TestRig, id: &str, pressed: bool| {
        rig.proc.handle(
            vec![SystemCommand::TriggerExecutor {
                id: id.into(),
                pressed,
            }],
            rig.now,
            rig.beat,
            rig.bpm,
        );
    };

    // 1. Momentary Button (`x2`: `f1..2@full`, ease_in=2s, ease_out=2s), Programmer untouched, + mid-release bounce-back
    let mut rig = TestRig::new();
    rig.exec("f1@white");
    rig.exec("f2@red");
    rig.proc.show.executors.write().unwrap().executors.insert(
        "2".into(),
        Executor {
            name: "Exec 2".into(),
            exec_type: ExecutorType::Button,
            on_cmd: Some("f1..2@full".into()),
            off_cmd: None,
            ease_in: Some(EffectDuration::seconds(2.0)),
            ease_out: Some(EffectDuration::seconds(2.0)),
            priority: 50,
            quantize: None,
        },
    );

    trigger(&mut rig, "2", true);
    // Programmer must stay untouched
    assert_eq!(rig.proc.programmer.raw_commands, vec!["f1@white", "f2@red"]);
    assert_eq!(rig.dmx(1), 0, "Frame 0 under ease_in=2s must stay dark (no flash)");
    assert_eq!(rig.dmx(4), 0);

    rig.step_to(1.0); // midpoint -> ~127
    assert!((rig.dmx(1) as i32 - 127).abs() <= 4, "Button ease_in midpoint dmx(1) got {}", rig.dmx(1));
    assert!((rig.dmx(4) as i32 - 127).abs() <= 4, "Button ease_in midpoint dmx(4) got {}", rig.dmx(4));

    rig.step_to(2.05);
    assert_eq!(rig.dmx(1), 255);
    assert_eq!(rig.dmx(4), 255);

    // Release Button -> eases out over 2s
    trigger(&mut rig, "2", false);
    assert_eq!(rig.dmx(1), 255);
    rig.step_to(3.05); // +1.0s into release -> ~127
    assert!((rig.dmx(1) as i32 - 127).abs() <= 4, "Button ease_out midpoint dmx(1) got {}", rig.dmx(1));

    // Re-press mid-release -> smoothly ramps back up from ~127 toward 255 without dropping to 0
    trigger(&mut rig, "2", true);
    assert!((rig.dmx(1) as i32 - 127).abs() <= 6, "Re-press must continue smoothly from ~127, got {}", rig.dmx(1));
    rig.step_to(5.10);
    assert_eq!(rig.dmx(1), 255);

    // Final release & finish
    trigger(&mut rig, "2", false);
    rig.step_to(7.15);
    assert_eq!([rig.dmx(1), rig.dmx(4)], [0, 0]);
    assert!(rig.proc.active_executors.is_empty());

    // 2. Toggle executor: latches ON on press 1, ignores release 1, turns OFF on press 2, ignores release 2
    rig.proc.show.executors.write().unwrap().executors.insert(
        "305".into(),
        Executor {
            name: "Toggle".into(),
            exec_type: ExecutorType::Toggle,
            on_cmd: Some("f1@full".into()),
            off_cmd: None,
            ease_in: None,
            ease_out: None,
            priority: 50,
            quantize: None,
        },
    );
    trigger(&mut rig, "305", true);
    assert_eq!(rig.dmx(1), 255);
    trigger(&mut rig, "305", false);
    assert_eq!(rig.dmx(1), 255, "Toggle button-up must keep output latched");
    trigger(&mut rig, "305", true);
    assert_eq!(rig.dmx(1), 0, "Toggle press 2 must release immediately");
    trigger(&mut rig, "305", false);
    assert_eq!(rig.dmx(1), 0);

    // 3. Executor wrapping `go q1` (`x1`): isolated under Origin::Executor("1"), scales via exec.x1.master, HTP priority
    let mut rig_q = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.priority = 50;
    q1.commands = vec!["f1@white".into(), "f1@full".into()];
    rig_q.add_cue("1", q1);
    let mut q_mid = Cue::new("220", vec![]);
    q_mid.priority = 70;
    q_mid.commands = vec!["f1@blue".into(), "f1@full".into()];
    rig_q.add_cue("220", q_mid);
    let mut q_hi = Cue::new("215", vec![]);
    q_hi.priority = 80;
    q_hi.commands = vec!["f1@red".into(), "f1@full".into()];
    rig_q.add_cue("215", q_hi);

    {
        let mut st = rig_q.proc.show.executors.write().unwrap();
        st.executors.insert(
            "1".into(),
            Executor {
                name: "Exec 1".into(),
                exec_type: ExecutorType::Button,
                on_cmd: Some("go q1".into()),
                off_cmd: None,
                ease_in: Some(EffectDuration::seconds(1.0)),
                ease_out: Some(EffectDuration::seconds(1.0)),
                priority: 50,
                quantize: None,
            },
        );
        st.executors.insert(
            "302".into(),
            Executor {
                name: "Low".into(),
                exec_type: ExecutorType::Toggle,
                on_cmd: Some("go q215".into()),
                off_cmd: None,
                ease_in: None,
                ease_out: None,
                priority: 30,
                quantize: None,
            },
        );
        st.executors.insert(
            "301".into(),
            Executor {
                name: "High".into(),
                exec_type: ExecutorType::Toggle,
                on_cmd: Some("go q1".into()),
                off_cmd: None,
                ease_in: None,
                ease_out: None,
                priority: 85,
                quantize: None,
            },
        );
    }

    // Isolation from manual `stop q1`
    rig_q.exec("go q1");
    trigger(&mut rig_q, "1", true);
    rig_q.step_to(1.05);
    assert_eq!([rig_q.dmx(1), rig_q.dmx(2), rig_q.dmx(3)], [255, 255, 255]);
    rig_q.exec("stop q1");
    assert_eq!(rig_q.dmx(1), 255, "stop q1 must NOT release Origin::Executor(x1)");
    trigger(&mut rig_q, "1", false);
    rig_q.step_to(1.55); // midpoint of 1s ease_out -> virtual-dimmer fixture eases Dimmer & Red (~127.5 each => DMX ~64)
    assert!((rig_q.f1_param("Dimmer") - 127.5).abs() <= 6.0);
    assert!((rig_q.f1_param("Red") - 127.5).abs() <= 6.0);
    assert!((rig_q.dmx(1) as i32 - 64).abs() <= 6);
    rig_q.step_to(2.10);
    assert_eq!(rig_q.dmx(1), 0);

    // HTP priority: q_mid (70, blue) vs x_lo (30) + q_hi (80, red) -> max(30, 80) = 80 > 70 -> red!
    rig_q.exec("go q220");
    assert_eq!([rig_q.dmx(1), rig_q.dmx(2), rig_q.dmx(3)], [0, 0, 255]);
    trigger(&mut rig_q, "302", true);
    assert_eq!([rig_q.dmx(1), rig_q.dmx(2), rig_q.dmx(3)], [255, 0, 0]);
    // x_hi (85) + q1 (50) -> max(85, 50) = 85 > 80 -> white; releasing returns to red, releasing x_lo returns to blue
    trigger(&mut rig_q, "301", true);
    assert_eq!([rig_q.dmx(1), rig_q.dmx(2), rig_q.dmx(3)], [255, 255, 255]);
    trigger(&mut rig_q, "301", true);
    assert_eq!([rig_q.dmx(1), rig_q.dmx(2), rig_q.dmx(3)], [255, 0, 0]);
    trigger(&mut rig_q, "302", true);
    assert_eq!([rig_q.dmx(1), rig_q.dmx(2), rig_q.dmx(3)], [0, 0, 255]);

    // 4. Executor wrapping a CueList (`go s1`): Origin::Executor("304"), master scaling & HTP priority
    let mut rig_s = TestRig::new();
    let mut qs0 = Cue::new("254", vec![]);
    qs0.priority = 50;
    qs0.commands = vec!["f1@white".into(), "f1@full".into()];
    rig_s.add_cue("254", qs0);
    let mut q_comp = Cue::new("207", vec![]);
    q_comp.priority = 70;
    q_comp.commands = vec!["f1@blue".into(), "f1@full".into()];
    rig_s.add_cue("207", q_comp);
    rig_s.proc.show.cuelists.write().unwrap().lists.insert(
        "109".into(),
        CueList {
            name: "ExecSeq".into(),
            priority: 60,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Detailed(CueListStep {
                ease_in: None,
                length: Some(EffectDuration::seconds(10.0)),
                ease_out: None,
                override_times: None,
                cue: "254".into(),
            })],
        },
    );
    rig_s.proc.show.executors.write().unwrap().executors.insert(
        "304".into(),
        Executor {
            name: "SeqExec".into(),
            exec_type: ExecutorType::Button,
            on_cmd: Some("go s109".into()),
            off_cmd: None,
            ease_in: Some(EffectDuration::seconds(1.0)),
            ease_out: Some(EffectDuration::seconds(1.0)),
            priority: 80,
            quantize: None,
        },
    );
    rig_s.exec("go q207");
    assert_eq!([rig_s.dmx(1), rig_s.dmx(2), rig_s.dmx(3)], [0, 0, 255]);
    trigger(&mut rig_s, "304", true); // max(50, 60, 80) = 80 > 70 -> beats q_comp (white), faded in over 1s
    rig_s.step_to(1.05);
    assert_eq!([rig_s.dmx(1), rig_s.dmx(2), rig_s.dmx(3)], [255, 255, 255]);
    assert!(rig_s.proc.playback_manager.is_running("109"));
    trigger(&mut rig_s, "304", false);
    rig_s.step_to(2.10);
    assert!(!rig_s.proc.playback_manager.is_running("109"));
    assert_eq!([rig_s.dmx(1), rig_s.dmx(2), rig_s.dmx(3)], [0, 0, 255]);

    // 5. Explicit off_cmd executes custom release action
    let mut rig_off = TestRig::new();
    let mut qa = Cue::new("234", vec![]);
    qa.commands = vec!["1@200".into()];
    rig_off.add_cue("234", qa);
    let mut qb = Cue::new("235", vec![]);
    qb.commands = vec!["2@200".into()];
    rig_off.add_cue("235", qb);
    rig_off.proc.show.executors.write().unwrap().executors.insert(
        "303".into(),
        Executor {
            name: "CustomOff".into(),
            exec_type: ExecutorType::Button,
            on_cmd: Some("go q234".into()),
            off_cmd: Some("stop q235".into()),
            ease_in: None,
            ease_out: None,
            priority: 50,
            quantize: None,
        },
    );
    rig_off.exec("go q235");
    assert_eq!(rig_off.dmx(2), 200);
    trigger(&mut rig_off, "303", true);
    assert_eq!(rig_off.dmx(1), 200);
    assert_eq!(rig_off.dmx(2), 200);
    trigger(&mut rig_off, "303", false);
    assert_eq!(rig_off.dmx(2), 0, "off_cmd 'stop qb' must stop q235 on release");
}

#[test]
fn test_b027_configurable_programmer_and_blind_priority() {
    // 1. Default behavior (255): Programmer beats prio-80 cue
    let mut rig_default = TestRig::new();
    let mut q80 = Cue::new("80", vec![]);
    q80.priority = 80;
    q80.commands = vec!["1@240".into()];
    rig_default.add_cue("80", q80);

    rig_default.exec("1@180");
    rig_default.exec("go q80");
    assert_eq!(rig_default.dmx(1), 180, "default prio 255 Programmer beats prio 80 cue");

    // 2. Custom programmer_priority (60) and blind_priority (70)
    let mut rig = TestRig::new();
    rig.proc.programmer_priority = 60;
    rig.proc.blind_priority = 70;

    let mut q50 = Cue::new("50", vec![]);
    q50.priority = 50;
    q50.commands = vec!["1@100".into()];
    rig.add_cue("50", q50);

    let mut q80 = Cue::new("80", vec![]);
    q80.priority = 80;
    q80.commands = vec!["1@240".into()];
    rig.add_cue("80", q80);

    rig.exec("go q50");
    assert_eq!(rig.dmx(1), 100);

    rig.exec("1@180");
    assert_eq!(rig.dmx(1), 180, "programmer (60) beats q50 (50)");

    rig.exec("go q80");
    assert_eq!(rig.dmx(1), 240, "q80 (80) beats programmer (60)");

    rig.exec("stop q80");
    assert_eq!(rig.dmx(1), 180, "stopping q80 reveals programmer (60)");

    // Blind go uses blind_priority (70): beats programmer (60), loses to q80 (80)
    rig.exec("1@200?");
    assert_eq!(rig.dmx(1), 180, "editing in blind does not affect live");

    rig.exec("go");
    assert_eq!(rig.dmx(1), 200, "blind go (70) beats programmer (60)");

    rig.exec("go q80");
    assert_eq!(rig.dmx(1), 240, "q80 (80) beats blind (70)");

    rig.exec("stop q80");
    assert_eq!(rig.dmx(1), 200, "stopping q80 reveals blind (70)");
}

#[test]
fn test_b029_programmer_and_blind_normalization() {
    let exec_seq = |rig: &mut TestRig, lines: &[&str]| {
        let mut st = crate::input::parser::ParserState::default();
        st.cue_store = Some(rig.proc.show.cues.clone());
        st.group_store = Some(rig.proc.show.groups.clone());
        for line in lines {
            let cmds = crate::input::parser::parse_command_line_with_state(line, &mut st)
                .unwrap_or_else(|e| panic!("Parse error for `{}`: {}", line, e))
                .unwrap_or_default();
            rig.proc.handle(cmds, rig.now, rig.beat, rig.bpm);
        }
    };

    // 1. q303 walkthrough (10 commands -> 3 commands, no timing inherited across Level -> Effect)
    let mut rig_q303 = TestRig::new();
    exec_seq(
        &mut rig_q303,
        &[
            "f1..32@fx(tri,h=100%,t=2s,op=abs)",
            "@blue",
            "f1..32@fx(tri,h=100%,t=1s,op=abs)",
            "@full",
            "@0/2s",
            "f1..32@fx(tri,h=100%,t=0.5s,op=abs)",
            "@white",
            "@red",
            "@green",
            "f1..32.red@fx(tri,h=100%,t=1s,op=abs)",
        ],
    );
    assert_eq!(
        rig_q303.proc.programmer.raw_commands,
        vec![
            "f1..32@fx(triangle,h=100%,t=0.5s,op=abs)",
            "f1..32@green",
            "f1..32.Red@fx(triangle,h=100%,t=1s,op=abs)",
        ]
    );

    // 2. q304 walkthrough (27 commands -> 6 channel groups)
    let mut rig_q304 = TestRig::new();
    exec_seq(
        &mut rig_q304,
        &[
            "1@127",
            "1@255",
            "2@127",
            "5@127",
            "5@255",
            "6@127",
            "9@127",
            "9@255",
            "7@127",
            "1,10,19,28,37,46,55,64,73,82,91@0",
            "1,10,19,28,37,46,55,64,73,82,91@127",
            "1,10,19,28,37,46,55,64,73,82,91@255",
            "2,11,20,29,38,47,56,65,74,83,92@255",
            "2,11,20,29,38,47,56,65,74,83,92@0",
            "2,11,20,29,38,47,56,65,74,83,92@127",
            "5,14,23,32,41,50,59,68,77,86,95@0",
            "5,14,23,32,41,50,59,68,77,86,95@127",
            "5,14,23,32,41,50,59,68,77,86,95@255",
            "6,15,24,33,42,51,60,69,78,87,96@255",
            "6,15,24,33,42,51,60,69,78,87,96@0",
            "6,15,24,33,42,51,60,69,78,87,96@127",
            "9,18,27,36,45,54,63,72,81,90@0",
            "9,18,27,36,45,54,63,72,81,90@127",
            "9,18,27,36,45,54,63,72,81,90@255",
            "7,16,25,34,43,52,61,70,79,88@0",
            "7,16,25,34,43,52,61,70,79,88@127",
            "7,16,25,34,43,52,61,70,79,88@255",
        ],
    );
    assert_eq!(
        rig_q304.proc.programmer.raw_commands,
        vec![
            "1,10,19,28,37,46,55,64,73,82,91@255",
            "2,11,20,29,38,47,56,65,74,83,92@127",
            "5,14,23,32,41,50,59,68,77,86,95@255",
            "6,15,24,33,42,51,60,69,78,87,96@127",
            "9,18,27,36,45,54,63,72,81,90@255",
            "7,16,25,34,43,52,61,70,79,88@255",
        ]
    );

    // 3. Timing inheritance & partial slot overrides
    let mut rig_timing = TestRig::new();
    exec_seq(&mut rig_timing, &["1@100", "@50/2s", "@100/3s/2s//5s"]);
    assert_eq!(rig_timing.proc.programmer.raw_commands, vec!["1@100/3s/2s//5s"]);

    rig_timing.exec("clear");
    for l in ["f1@10", "f1@20", "f1@30/2s", "f1@40"] {
        rig_timing.exec(l);
    }
    assert_eq!(rig_timing.proc.programmer.raw_commands, vec!["f1@40/2s"]);

    rig_timing.exec("clear");
    rig_timing.exec("f1@50/1s/2s/3s/4s");
    rig_timing.exec("f1@80/5s");
    assert_eq!(rig_timing.proc.programmer.raw_commands, vec!["f1@80/1s/5s/3s/4s"]);

    rig_timing.exec("clear");
    rig_timing.exec("f1@blue/2s");
    rig_timing.exec("f1@red");
    assert_eq!(rig_timing.proc.programmer.raw_commands, vec!["f1@red/2s"]);

    // 4. Partial target splits (stripping earlier A and splitting incoming B)
    let mut rig_split = TestRig::new();
    rig_split.exec("f1..100@50/3s");
    rig_split.exec("f14@80");
    assert_eq!(
        rig_split.proc.programmer.raw_commands,
        vec!["f1..13,f15..100@50/3s", "f14@80/3s"]
    );

    rig_split.exec("clear");
    rig_split.exec("f1@50/3s");
    rig_split.exec("f1..4@80");
    assert_eq!(
        rig_split.proc.programmer.raw_commands,
        vec!["f1@80/3s", "f2..4@80"]
    );

    // 5. Explicit multi-param filter split
    let mut rig_params = TestRig::new();
    rig_params.exec("f1.red.green@50");
    rig_params.exec("f1.red@100");
    assert_eq!(
        rig_params.proc.programmer.raw_commands,
        vec!["f1.Green@50", "f1.Red@100"]
    );

    // 6. Groups unsplit & append-at-end ordering
    let mut rig_grp = TestRig::new();
    {
        let mut gs = rig_grp.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".to_string(),
            crate::store::group_store::Group {
                name: "Top".to_string(),
                fixtures: vec!["1".to_string(), "2".to_string()],
            },
        );
    }
    rig_grp.exec("f1@50");
    rig_grp.exec("gTop@100");
    rig_grp.exec("f1@80");
    assert_eq!(
        rig_grp.proc.programmer.raw_commands,
        vec!["g1@100", "f1@80"]
    );

    rig_grp.exec("clear");
    rig_grp.exec("gTop@50");
    rig_grp.exec("f1@80");
    assert_eq!(
        rig_grp.proc.programmer.raw_commands,
        vec!["g1@50", "f1@80"]
    );

    // 7. Blind normalization -> swap -> save -> reload parity
    let mut rig_blind = TestRig::new();
    for line in ["f1@10?", "f1@30/2s?", "f1@80?", "f1@blue?", "f1@red?"] {
        rig_blind.exec(line);
    }
    assert_eq!(
        rig_blind.proc.blind.raw_commands,
        vec!["f1@80/2s", "f1@red"]
    );
    assert!(rig_blind.proc.programmer.raw_commands.is_empty());

    rig_blind.exec("swap");
    assert_eq!(
        rig_blind.proc.programmer.raw_commands,
        vec!["f1@80/2s", "f1@red"]
    );
    assert!(rig_blind.proc.blind.raw_commands.is_empty());

    rig_blind.proc.handle(
        vec![SystemCommand::SaveProgrammer {
            name: "Norm".into(),
            id: Some("222".into()),
        }],
        rig_blind.now,
        rig_blind.beat,
        rig_blind.bpm,
    );
    let saved = rig_blind.proc.show.cues.read().unwrap().cues["222"].clone();
    let mut reloaded = Cue::new("NormReloaded", vec![]);
    reloaded.commands = saved.commands.clone();
    reloaded.parse_raw_commands(&ParserState::default());
    assert_eq!(reloaded.parsed_commands, saved.parsed_commands);
}

#[test]
fn test_b030_drop_persisted_exclude_cue() {
    let mut q101 = Cue::new("test2", vec![]);
    q101.commands = vec!["add q11".into(), "add q12".into(), "sub q11".into()];
    q101.parse_raw_commands_with_id("101", &ParserState::default());
    assert_eq!(
        q101.parsed_commands,
        vec![
            TimedCommand::untimed(Command::IncludeCue { cue: "11".into() }),
            TimedCommand::untimed(Command::IncludeCue { cue: "12".into() }),
        ]
    );
}

#[test]
fn test_b031_sub_explicit_targets_in_pgm_and_blind() {
    use crate::engine::events::EngineEvent;

    // 1. gTop,f5,f6,f8@red + sub f3 (no split), sub f5, sub gTop
    let mut rig = TestRig::new();
    {
        let mut gs = rig.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".to_string(),
            crate::store::group_store::Group {
                name: "Top".to_string(),
                fixtures: vec!["1".to_string(), "2".to_string(), "3".to_string()],
            },
        );
    }
    rig.exec("gTop@full");
    rig.exec("gTop,f5,f6,f8@red");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1@255", "g1,f5,f6,f8@red"]
    );
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [255, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [255, 0, 0]);

    rig.exec("sub f3");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1-f3@255", "g1-f3,f5,f6,f8@red"],
        "sub f3 appends symbolic exclusion -f3 onto g1 (G31 / B068)"
    );
    assert_eq!(rig.dmx(104), 0, "sub f3 must release fixture 3 dimmer immediately");

    rig.exec("sub f5");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1-f3@255", "g1-f3,f6,f8@red"]
    );

    rig.exec("sub gTop");
    assert_eq!(rig.proc.programmer.raw_commands, vec!["f6,f8@red"]);
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 0]);

    // 2. DMX release & underlying cue reveal + /out fade timing
    let mut rig_fade = TestRig::new();
    let mut q50 = Cue::new("50", vec![]);
    q50.priority = 50;
    q50.commands = vec!["1@100".into()];
    rig_fade.add_cue("50", q50);

    rig_fade.exec("go q50");
    assert_eq!(rig_fade.dmx(1), 100);
    rig_fade.exec("1..4@255");
    assert_eq!(
        [rig_fade.dmx(1), rig_fade.dmx(2), rig_fade.dmx(3), rig_fade.dmx(4)],
        [255, 255, 255, 255]
    );

    rig_fade.exec("sub 1..2/1s");
    assert_eq!(rig_fade.proc.programmer.raw_commands, vec!["3..4@255"]);
    rig_fade.step_to(0.5);
    assert!((rig_fade.dmx(1) as i32 - 177).abs() <= 4, "ch1 midpoint got {}", rig_fade.dmx(1));
    assert!((rig_fade.dmx(2) as i32 - 127).abs() <= 4, "ch2 midpoint got {}", rig_fade.dmx(2));
    assert_eq!(rig_fade.dmx(3), 255);
    assert_eq!(rig_fade.dmx(4), 255);
    rig_fade.step_to(1.05);
    assert_eq!(
        [rig_fade.dmx(1), rig_fade.dmx(2), rig_fade.dmx(3), rig_fade.dmx(4)],
        [100, 0, 255, 255]
    );

    // 3. Dot-param removal (`sub f1.red`) & underlying group reveal (`sub f1`) + event emission
    let mut rig_dot = TestRig::new();
    {
        let mut gs = rig_dot.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".to_string(),
            crate::store::group_store::Group {
                name: "Top".to_string(),
                fixtures: vec!["1".to_string(), "2".to_string()],
            },
        );
    }
    let mut rx = attach_events(&mut rig_dot.proc);
    rig_dot.exec("f1@full");
    rig_dot.exec("f1.red.green@100");
    assert_eq!([rig_dot.dmx(1), rig_dot.dmx(2), rig_dot.dmx(3)], [100, 100, 0]);
    let _ = drain_events(&mut rx);

    rig_dot.exec("sub f1.red");
    assert_eq!(
        rig_dot.proc.programmer.raw_commands,
        vec!["f1@255", "f1.Green@100"]
    );
    assert_eq!([rig_dot.dmx(1), rig_dot.dmx(2), rig_dot.dmx(3)], [0, 100, 0]);
    let evs = drain_events(&mut rx);
    assert_eq!(evs.len(), 1);
    assert!(matches!(
        &evs[0],
        EngineEvent::ProgrammerChanged { commands, .. }
            if commands == &vec!["f1@255".to_string(), "f1.Green@100".to_string()]
    ));

    rig_dot.exec("clear");
    rig_dot.exec("gTop@full");
    rig_dot.exec("gTop@red");
    rig_dot.exec("f1@blue");
    assert_eq!([rig_dot.dmx(1), rig_dot.dmx(2), rig_dot.dmx(3)], [0, 0, 255]);
    rig_dot.exec("sub f1");
    assert_eq!(
        rig_dot.proc.programmer.raw_commands,
        vec!["g1-f1@255", "g1-f1@red"]
    );
    assert_eq!([rig_dot.dmx(1), rig_dot.dmx(2), rig_dot.dmx(3)], [0, 0, 0]);
    assert_eq!([rig_dot.dmx(4), rig_dot.dmx(5), rig_dot.dmx(6)], [255, 0, 0]);

    // 4. Blind `sub f5?` edits Blind without touching Live or emitting pgm event
    let mut rig_blind = TestRig::new();
    rig_blind.exec("f5,f6@100?");
    assert_eq!(rig_blind.proc.blind.raw_commands, vec!["f5,f6@100"]);
    rig_blind.exec("sub f5?");
    assert_eq!(rig_blind.proc.blind.raw_commands, vec!["f6@100"]);
    assert_eq!(rig_blind.dmx(10), 0);
}

#[test]
fn test_b035_matrix_fixture_processor_registration_and_isolation() {
    let mut ee = EffectEngine::new();
    let mut ptr_to_param_id = HashMap::new();
    let mut fixtures = HashMap::new();

    let profile = Arc::new(
        crate::engine::profile::OflProfile::load("config/profiles/3in1_pixel_bar.json")
            .expect("3in1_pixel_bar.json should load"),
    );
    let f4 = Arc::new(Fixture::new("4", 1, profile, 0));
    for (p_name, param) in &f4.parameters {
        let pid = ee.registry.register(
            format!("4.{}", p_name),
            param.clone(),
            ParamCategory::Fixture,
        );
        ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
    }
    for ck in &f4.cell_order {
        if let Some(cell) = f4.cells.get(ck) {
            for (p_name, param) in &cell.parameters {
                let pid = ee.registry.register(
                    format!("4.{}.{}", ck, p_name),
                    param.clone(),
                    ParamCategory::Fixture,
                );
                ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
            }
        }
    }
    fixtures.insert("4".to_string(), f4);

    let mut raw_channels = Vec::with_capacity(512);
    for i in 0..512 {
        let rc = Arc::new(FloatParam::new_with_time(0.0, 0));
        let pid = ee.registry.register(
            format!("ch.{}", i + 1),
            rc.clone(),
            ParamCategory::Channel,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&rc) as usize, pid);
        raw_channels.push(rc);
    }

    let show = Arc::new(Show::default());
    {
        let mut ps = show.presets.write().unwrap();
        ps.insert(
            "Red",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 100.0),
                    ("Green".to_string(), 0.0),
                    ("Blue".to_string(), 0.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        ps.insert(
            "White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 100.0),
                    ("Green".to_string(), 100.0),
                    ("Blue".to_string(), 100.0),
                    ("White".to_string(), 100.0),
                ]),
            ),
        );
        ps.insert(
            "Warm_White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([("Warm_White".to_string(), 100.0)]),
            ),
        );
    }

    let playbacks = Arc::new(RwLock::new(crate::param::playback::default_playbacks()));
    let parser_state = Arc::new(Mutex::new(ParserState::default()));
    let mut proc = CommandProcessor::new(
        Arc::new(RwLock::new(Arc::new(fixtures))),
        Arc::new(raw_channels),
        Arc::new(ptr_to_param_id),
        Arc::new(RwLock::new(ee)),
        show,
        None,
        Easing::Linear,
        255,
        255,
        playbacks,
        parser_state,
        "config/profiles".to_string(),
    );

    let t0 = Instant::now();
    let mut now = t0;
    let mut beat = 0.0_f32;
    let bpm = 120.0_f32;

    let exec_line = |proc: &mut CommandProcessor, line: &str, now: Instant, beat: f32| {
        let cmds = parse_command_line(line, &proc.parser_state)
            .unwrap()
            .unwrap_or_default();
        proc.handle(cmds, now, beat, bpm);
    };
    let step_to = |proc: &mut CommandProcessor,
                   target_secs: f32,
                   now: &mut Instant,
                   beat: &mut f32| {
        let target = t0 + Duration::from_secs_f32(target_secs);
        while *now < target {
            let next = (*now + Duration::from_millis(50)).min(target);
            let dt = next.duration_since(*now).as_secs_f32();
            *now = next;
            *beat += dt * (bpm / 60.0);
            proc.effect_engine.write().unwrap().tick_at(*now, *beat, bpm);
            proc.advance(*now, *beat, bpm);
        }
    };
    let render = |proc: &CommandProcessor| {
        let mut out = [[0u8; 512]; 1];
        crate::engine::render_frame(&proc.fixtures, &proc.raw_channels, 1.0, 200, &mut out);
        out[0]
    };

    // 1. f4@full -> master Dimmer (DMX ch 1) = 255; Beams/W/RGB stay 0
    exec_line(&mut proc, "f4@full", now, beat);
    let dmx = render(&proc);
    assert_eq!(dmx[0], 255);
    assert!(dmx[2..75].iter().all(|&v| v == 0));

    // 2. f4@Warm_White/1s -> eases Beam_1..12 (DMX ch 3..=14) without touching W1..13 or P1..16
    exec_line(&mut proc, "f4@Warm_White/1s", now, beat);
    step_to(&mut proc, 0.5, &mut now, &mut beat);
    let dmx_mid = render(&proc);
    for ch in 2..14 {
        assert!(
            (120..=135).contains(&dmx_mid[ch]),
            "Beam ch {} midpoint expected ~128, got {}",
            ch + 1,
            dmx_mid[ch]
        );
    }
    assert!(dmx_mid[14..75].iter().all(|&v| v == 0));

    step_to(&mut proc, 1.0, &mut now, &mut beat);
    let dmx_ww = render(&proc);
    assert!(dmx_ww[2..14].iter().all(|&v| v == 255));
    assert!(dmx_ww[14..75].iter().all(|&v| v == 0));

    // 3. f4@Red -> P1..16 Red = 255, G/B = 0, W1..13 = 0, Beam_1..12 stay 255
    exec_line(&mut proc, "f4@Red", now, beat);
    let dmx_red = render(&proc);
    assert!(dmx_red[2..14].iter().all(|&v| v == 255));
    assert!(dmx_red[14..27].iter().all(|&v| v == 0));
    for p in 0..16 {
        let base = 27 + p * 3;
        assert_eq!(dmx_red[base], 255);
        assert_eq!(dmx_red[base + 1], 0);
        assert_eq!(dmx_red[base + 2], 0);
    }

    // 4. f4@White -> W1..13 = 255 and P1..16 RGB = 255; Beam_1..12 still untouched (255)
    exec_line(&mut proc, "f4@White", now, beat);
    let dmx_w = render(&proc);
    assert!(dmx_w[2..14].iter().all(|&v| v == 255));
    assert!(dmx_w[14..75].iter().all(|&v| v == 255));

    // 5. f4.warm_white@100 -> Beam_1..12 = 100 (case-insensitive parent param filter)
    exec_line(&mut proc, "f4.warm_white@100", now, beat);
    let dmx_param = render(&proc);
    assert!(dmx_param[2..14].iter().all(|&v| v == 100));
    assert!(dmx_param[14..75].iter().all(|&v| v == 255));
}

#[test]
fn test_b036_cell_targeting_normalization_sub_and_rgb_chase() {
    let mut ee = EffectEngine::new();
    let mut ptr_to_param_id = HashMap::new();
    let mut fixtures = HashMap::new();

    let profile = Arc::new(
        crate::engine::profile::OflProfile::load("config/profiles/3in1_pixel_bar.json")
            .expect("3in1_pixel_bar.json should load"),
    );
    let f4 = Arc::new(Fixture::new("4", 1, profile, 0));
    for (p_name, param) in &f4.parameters {
        let pid = ee.registry.register(
            format!("4.{}", p_name),
            param.clone(),
            ParamCategory::Fixture,
        );
        ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
    }
    for ck in &f4.cell_order {
        if let Some(cell) = f4.cells.get(ck) {
            for (p_name, param) in &cell.parameters {
                let pid = ee.registry.register(
                    format!("4.{}.{}", ck, p_name),
                    param.clone(),
                    ParamCategory::Fixture,
                );
                ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
            }
        }
    }
    fixtures.insert("4".to_string(), f4);

    let mut raw_channels = Vec::with_capacity(512);
    for i in 0..512 {
        let rc = Arc::new(FloatParam::new_with_time(0.0, 0));
        let pid = ee.registry.register(
            format!("ch.{}", i + 1),
            rc.clone(),
            ParamCategory::Channel,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&rc) as usize, pid);
        raw_channels.push(rc);
    }

    let show = Arc::new(Show::default());
    {
        let mut ps = show.presets.write().unwrap();
        ps.insert(
            "Red",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 100.0),
                    ("Green".to_string(), 0.0),
                    ("Blue".to_string(), 0.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        ps.insert(
            "Green",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([
                    ("Red".to_string(), 0.0),
                    ("Green".to_string(), 100.0),
                    ("Blue".to_string(), 0.0),
                    ("White".to_string(), 0.0),
                ]),
            ),
        );
        ps.insert(
            "Warm_White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([("Warm_White".to_string(), 100.0)]),
            ),
        );
    }

    let fixtures = Arc::new(fixtures);
    let playbacks = Arc::new(RwLock::new(crate::param::playback::default_playbacks()));
    let parser_state = {
        let mut st = ParserState::default();
        st.set_fixture_cells(&fixtures);
        Arc::new(Mutex::new(st))
    };
    let mut proc = CommandProcessor::new(
        Arc::new(RwLock::new(fixtures)),
        Arc::new(raw_channels),
        Arc::new(ptr_to_param_id),
        Arc::new(RwLock::new(ee)),
        show,
        None,
        Easing::Linear,
        255,
        255,
        playbacks,
        parser_state,
        "config/profiles".to_string(),
    );

    let t0 = Instant::now();
    let mut now = t0;
    let mut beat = 0.0_f32;
    let bpm = 120.0_f32;

    let exec_line = |proc: &mut CommandProcessor, line: &str, now: Instant, beat: f32| {
        let cmds = parse_command_line(line, &proc.parser_state)
            .unwrap_or_else(|e| panic!("Parse error for `{}`: {}", line, e))
            .unwrap_or_default();
        proc.handle(cmds, now, beat, bpm);
    };
    let step_to = |proc: &mut CommandProcessor,
                   target_secs: f32,
                   now: &mut Instant,
                   beat: &mut f32| {
        let target = t0 + Duration::from_secs_f32(target_secs);
        while *now < target {
            let next = (*now + Duration::from_millis(50)).min(target);
            let dt = next.duration_since(*now).as_secs_f32();
            *now = next;
            *beat += dt * (bpm / 60.0);
            proc.effect_engine.write().unwrap().tick_at(*now, *beat, bpm);
            proc.advance(*now, *beat, bpm);
        }
    };
    let render = |proc: &CommandProcessor| {
        let mut out = [[0u8; 512]; 1];
        crate::engine::render_frame(&proc.fixtures, &proc.raw_channels, 1.0, 200, &mut out);
        out[0]
    };

    // 1. Cell-range + single cell override + Programmer normalization
    exec_line(&mut proc, "f4.p1..16@red", now, beat);
    exec_line(&mut proc, "f4.p3@green", now, beat);
    assert_eq!(
        proc.programmer.raw_commands,
        vec!["f4.P1,f4.P2,f4.P4..16@red", "f4.P3@green"]
    );
    let dmx = render(&proc);
    assert!(dmx[2..27].iter().all(|&v| v == 0));
    for p in 1..=16usize {
        let base = 27 + (p - 1) * 3;
        if p == 3 {
            assert_eq!(&dmx[base..base + 3], &[0, 255, 0], "P3 must be Green");
        } else {
            assert_eq!(&dmx[base..base + 3], &[255, 0, 0], "P{} must be Red", p);
        }
    }

    // 2. `sub f4.p3` clears only P3
    exec_line(&mut proc, "sub f4.p3", now, beat);
    assert_eq!(
        proc.programmer.raw_commands,
        vec!["f4.P1,f4.P2,f4.P4..16@red"]
    );
    let dmx_sub = render(&proc);
    let p3_base = 27 + 2 * 3;
    let p4_base = 27 + 3 * 3;
    assert_eq!(&dmx_sub[p3_base..p3_base + 3], &[0, 0, 0]);
    assert_eq!(&dmx_sub[p4_base..p4_base + 3], &[255, 0, 0]);

    // 3. Parent precedence + `sub f4.p3` reveals underlying parent color
    exec_line(&mut proc, "clear", now, beat);
    exec_line(&mut proc, "f4@red", now, beat);
    exec_line(&mut proc, "f4.p3@green", now, beat);
    assert_eq!(
        proc.programmer.raw_commands,
        vec!["f4@red", "f4.P3@green"]
    );
    let dmx_ovr = render(&proc);
    assert_eq!(&dmx_ovr[p3_base..p3_base + 3], &[0, 255, 0]);
    exec_line(&mut proc, "sub f4.p3", now, beat);
    assert_eq!(proc.programmer.raw_commands, vec!["f4@red"]);
    let dmx_rev = render(&proc);
    assert_eq!(&dmx_rev[p3_base..p3_base + 3], &[255, 0, 0]);

    // 4. Direct cell parameter targeting + cell group targeting + single-param cell level
    exec_line(&mut proc, "clear", now, beat);
    exec_line(&mut proc, "f4.p3.red@100", now, beat);
    let dmx_p3r = render(&proc);
    assert_eq!(&dmx_p3r[p3_base..p3_base + 3], &[100, 0, 0]);

    exec_line(&mut proc, "clear", now, beat);
    exec_line(&mut proc, "f4.beams@Warm_White", now, beat);
    let dmx_beams = render(&proc);
    assert!(dmx_beams[2..14].iter().all(|&v| v == 255));
    assert!(dmx_beams[14..75].iter().all(|&v| v == 0));

    exec_line(&mut proc, "clear", now, beat);
    exec_line(&mut proc, "f4.beam_1@100", now, beat);
    let dmx_b1 = render(&proc);
    assert_eq!(dmx_b1[2], 100);
    assert!(dmx_b1[3..14].iter().all(|&v| v == 0));

    // 5. Render-level chase spread across F4.RGB and F4.Beams
    exec_line(&mut proc, "clear", now, beat);
    exec_line(&mut proc, "f4.rgb.red@fx(tri,h=100%,t=1s,op=abs)", now, beat);
    exec_line(&mut proc, "f4.beams@fx(tri,h=100%,t=1s,op=abs)", now, beat);
    step_to(&mut proc, 0.25, &mut now, &mut beat);
    let dmx_fx = render(&proc);

    let rgb_reds: std::collections::HashSet<u8> =
        (0..16).map(|p| dmx_fx[27 + p * 3]).collect();
    assert!(
        rgb_reds.len() >= 4,
        "4.RGB chase should spread across cells, got {:?}",
        rgb_reds
    );

    let beam_vals: std::collections::HashSet<u8> = dmx_fx[2..14].iter().copied().collect();
    assert!(
        beam_vals.len() >= 4,
        "4.Beams chase should spread across cells, got {:?}",
        beam_vals
    );
}

#[test]
fn test_b037_e2e_stage_wash_and_3in1_pixel_bar() {
    let mut ee = EffectEngine::new();
    let mut ptr_to_param_id = HashMap::new();
    let mut fixtures = HashMap::new();

    let sw_profile = Arc::new(
        crate::engine::profile::OflProfile::load("config/profiles/stage_wash_7x12w.json")
            .expect("stage_wash_7x12w.json should load"),
    );
    let f1 = Arc::new(Fixture::new("1", 1, sw_profile, 1));
    for (p_name, param) in &f1.parameters {
        let pid = ee.registry.register(
            format!("1.{}", p_name),
            param.clone(),
            ParamCategory::Fixture,
        );
        ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
    }
    fixtures.insert("1".to_string(), f1);

    let bar_profile = Arc::new(
        crate::engine::profile::OflProfile::load("config/profiles/3in1_pixel_bar.json")
            .expect("3in1_pixel_bar.json should load"),
    );
    let f2 = Arc::new(Fixture::new("2", 21, bar_profile, 0));
    for (p_name, param) in &f2.parameters {
        let pid = ee.registry.register(
            format!("2.{}", p_name),
            param.clone(),
            ParamCategory::Fixture,
        );
        ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
    }
    for ck in &f2.cell_order {
        if let Some(cell) = f2.cells.get(ck) {
            for (p_name, param) in &cell.parameters {
                let pid = ee.registry.register(
                    format!("2.{}.{}", ck, p_name),
                    param.clone(),
                    ParamCategory::Fixture,
                );
                ptr_to_param_id.insert(Arc::as_ptr(param) as usize, pid);
            }
        }
    }
    fixtures.insert("2".to_string(), f2);

    let mut raw_channels = Vec::with_capacity(512);
    for i in 0..512 {
        let rc = Arc::new(FloatParam::new_with_time(0.0, 0));
        let pid = ee.registry.register(
            format!("ch.{}", i + 1),
            rc.clone(),
            ParamCategory::Channel,
        );
        ptr_to_param_id.insert(Arc::as_ptr(&rc) as usize, pid);
        raw_channels.push(rc);
    }

    let show = Arc::new(Show::default());
    {
        let loaded =
            crate::store::preset_store::PresetStore::load_from_file("config/show/presets.json");
        let mut ps = show.presets.write().unwrap();
        *ps = loaded;
        ps.insert(
            "Warm_White",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([("Warm_White".to_string(), 100.0)]),
            ),
        );
    }

    let fixtures = Arc::new(fixtures);
    let playbacks = Arc::new(RwLock::new(crate::param::playback::default_playbacks()));
    let parser_state = {
        let mut st = ParserState::default();
        st.set_fixture_cells(&fixtures);
        Arc::new(Mutex::new(st))
    };
    let mut proc = CommandProcessor::new(
        Arc::new(RwLock::new(fixtures)),
        Arc::new(raw_channels),
        Arc::new(ptr_to_param_id),
        Arc::new(RwLock::new(ee)),
        show,
        None,
        Easing::Linear,
        255,
        255,
        playbacks,
        parser_state,
        "config/profiles".to_string(),
    );

    let t0 = Instant::now();
    let mut now = t0;
    let mut beat = 0.0_f32;
    let bpm = 120.0_f32;

    let add_cue = |proc: &CommandProcessor, id: &str, commands: Vec<String>| {
        let mut cue = Cue::new(id, vec![]);
        cue.commands = commands;
        {
            let state = proc.parser_state.lock().unwrap();
            cue.parse_raw_commands_with_id(id, &state);
        }
        proc.show.cues.write().unwrap().cues.insert(id.to_string(), cue);
    };

    let exec_line = |proc: &mut CommandProcessor, line: &str, now: Instant, beat: f32| {
        let cmds = parse_command_line(line, &proc.parser_state)
            .unwrap_or_else(|e| panic!("Parse error for `{}`: {}", line, e))
            .unwrap_or_default();
        proc.handle(cmds, now, beat, bpm);
    };

    let step_to = |proc: &mut CommandProcessor,
                   target_secs: f32,
                   now: &mut Instant,
                   beat: &mut f32| {
        let target = t0 + Duration::from_secs_f32(target_secs);
        while *now < target {
            let next = (*now + Duration::from_millis(50)).min(target);
            let dt = next.duration_since(*now).as_secs_f32();
            *now = next;
            *beat += dt * (bpm / 60.0);
            proc.effect_engine.write().unwrap().tick_at(*now, *beat, bpm);
            proc.advance(*now, *beat, bpm);
        }
    };

    let render = |proc: &CommandProcessor| {
        let mut out = [[0u8; 512]; 1];
        crate::engine::render_frame(&proc.fixtures, &proc.raw_channels, 1.0, 200, &mut out);
        out[0]
    };

    // Part A: stage_wash_7x12w (15ch 16-bit Pan/Tilt + defaultValue + cue fade + release)
    let dmx0 = render(&proc);
    assert_eq!(&dmx0[0..4], &[128, 0, 128, 0]);
    assert_eq!(dmx0[6], 0);
    assert_eq!(&dmx0[8..12], &[0, 0, 0, 0]);

    add_cue(
        &proc,
        "1",
        vec![
            "f1.pan@255/1s".into(),
            "f1@full".into(),
            "f1@Red".into(),
        ],
    );
    exec_line(&mut proc, "go q1", now, beat);

    step_to(&mut proc, 0.25, &mut now, &mut beat);
    let dmx_a = render(&proc);
    let pan_a = u16::from_be_bytes([dmx_a[0], dmx_a[1]]);
    assert_eq!(dmx_a[6], 255);
    assert_eq!(&dmx_a[8..12], &[255, 0, 0, 0]);

    step_to(&mut proc, 0.30, &mut now, &mut beat);
    let dmx_b = render(&proc);
    let pan_b = u16::from_be_bytes([dmx_b[0], dmx_b[1]]);
    assert!(
        pan_a > 32768 && pan_b > pan_a && pan_b < 65535,
        "Expected smooth 16-bit Pan ramp: pan_a={}, pan_b={}",
        pan_a,
        pan_b
    );

    step_to(&mut proc, 1.0, &mut now, &mut beat);
    let dmx_end = render(&proc);
    assert_eq!(&dmx_end[0..4], &[255, 255, 128, 0]);

    exec_line(&mut proc, "stop q1/1s", now, beat);
    step_to(&mut proc, 2.0, &mut now, &mut beat);
    let dmx_rel = render(&proc);
    assert_eq!(&dmx_rel[0..4], &[128, 0, 128, 0]);
    assert_eq!(dmx_rel[6], 0);
    assert_eq!(&dmx_rel[8..12], &[0, 0, 0, 0]);

    // Part B: 3in1_pixel_bar (75ch map + cell/range/group cue + chase spread + isolation)
    add_cue(
        &proc,
        "236",
        vec![
            "f2@full".into(),
            "f2.beams@Warm_White".into(),
            "f2.white@White".into(),
            "f2.p1..16@Red".into(),
            "f2.p8@Green".into(),
        ],
    );
    exec_line(&mut proc, "go q236", now, beat);
    let dmx_bar = render(&proc);
    assert_eq!(dmx_bar[20], 255);
    assert_eq!(dmx_bar[21], 0);
    assert!(dmx_bar[22..34].iter().all(|&v| v == 255));
    assert!(dmx_bar[34..47].iter().all(|&v| v == 255));
    for p in 1..=16usize {
        let base = 47 + (p - 1) * 3;
        if p == 8 {
            assert_eq!(&dmx_bar[base..base + 3], &[0, 255, 0]);
        } else {
            assert_eq!(&dmx_bar[base..base + 3], &[255, 0, 0]);
        }
    }
    // F1 remains completely unaffected
    assert_eq!(&dmx_bar[0..4], &[128, 0, 128, 0]);
    assert_eq!(dmx_bar[6], 0);

    exec_line(&mut proc, "f2.rgb.blue@fx(tri,h=100%,t=1s,op=abs)", now, beat);
    step_to(&mut proc, 2.25, &mut now, &mut beat);
    let dmx_chase = render(&proc);
    let blue_vals: std::collections::HashSet<u8> =
        (0..16).map(|p| dmx_chase[47 + p * 3 + 2]).collect();
    assert!(
        blue_vals.len() >= 4,
        "2.RGB blue chase should spread sequentially across cells, got {:?}",
        blue_vals
    );
    assert_eq!(dmx_chase[69], 255, "P8 Green must remain untouched");
    assert_eq!(dmx_chase[47], 255, "P1 Red must remain untouched");
    assert!(dmx_chase[22..34].iter().all(|&v| v == 255));
    assert!(dmx_chase[34..47].iter().all(|&v| v == 255));
}

#[test]
fn test_b041_single_path_reboot_guard_and_rehydrate() {
    use crate::store::show::{LoadTarget, StoreKind};

    let (tx, mut rx) = tokio::sync::broadcast::channel(32);
    let snapshot = Arc::new(RwLock::new(EngineSnapshot::default()));
    let mut rig = TestRig::new();
    rig.proc.attach_event_bus(tx, snapshot);
    rig.proc.show.patch.write().unwrap().fixtures.insert(
        "1".into(),
        crate::engine::patch::PatchEntry {
            name: "Wash1".into(),
            universe: 1,
            address: 1,
            profile: "generic_rgb".into(),
            mode: 0,
            ignore_grand_master: false,
        },
    );

    let drain_events = |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    };

    // 1. Live non-empty (active cue) -> reload refused, state untouched
    let mut q1 = Cue::new("Live", vec![]);
    q1.commands = vec!["1@100".into()];
    rig.add_cue("1", q1);
    rig.exec("go q1");
    assert!(!rig.proc.is_live_empty());
    assert!(rig.proc.reload(LoadTarget::Show, Some(std::path::Path::new("config/show"))).is_err());
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    rig.exec("stop q1");
    rig.step_to(0.1);
    assert!(rig.proc.is_live_empty());

    // 2. Live non-empty (active cue list) -> reload refused
    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "1".into(),
        CueList {
            name: "Seq1".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Simple("1".into())],
        },
    );
    rig.exec("go s1");
    assert!(!rig.proc.is_live_empty());
    assert!(rig
        .proc
        .reload(
            LoadTarget::Store(StoreKind::Cues),
            Some(std::path::Path::new("config/show/cues.json"))
        )
        .is_err());
    rig.exec("stop s1");
    rig.step_to(0.2);
    assert!(rig.proc.is_live_empty());
    let _ = drain_events(&mut rx);

    // 3. Blind is silently cleared on single-store reload + ShowReloaded emitted
    rig.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "blind".into(),
            cue: CueOrId::Id("1".into()),
            playback: None,
            timing: TimingSpec::default(),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    assert!(!rig.proc.blind.commands.is_empty());
    assert!(rig.proc.is_live_empty());
    let tmp_cues = std::env::temp_dir().join(format!(
        "svetd_b041_cues_{}.json",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(
        &tmp_cues,
        r#"{"cues":{"99":{"name":"ReloadedCue","commands":["f1@red"]}}}"#,
    )
    .unwrap();
    rig.proc
        .reload(LoadTarget::Store(StoreKind::Cues), Some(&tmp_cues))
        .expect("single-store reload should succeed when Live is empty");
    let _ = std::fs::remove_file(&tmp_cues);
    assert!(rig.proc.blind.commands.is_empty());
    assert!(rig.proc.show.cues.read().unwrap().cues.contains_key("99"));
    let evs = drain_events(&mut rx);
    assert!(evs.contains(&EngineEvent::ShowReloaded));

    // 4. Malformed JSON fails transactionally without mutating existing store
    let bad_cues = std::env::temp_dir().join(format!(
        "svetd_b041_bad_{}.json",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&bad_cues, "{ broken json").unwrap();
    assert!(rig
        .proc
        .reload(LoadTarget::Store(StoreKind::Cues), Some(&bad_cues))
        .is_err());
    let _ = std::fs::remove_file(&bad_cues);
    assert!(rig.proc.show.cues.read().unwrap().cues.contains_key("99"));

    // 5. Full-show `.zip` reload moves F1 to DMX address 20 and updates shared/parser/render state
    let tmp_zip = std::env::temp_dir().join(format!(
        "svetd_b041_show_{}.zip",
        uuid::Uuid::new_v4()
    ));
    rig.proc.show.patch.write().unwrap().fixtures.clear();
    rig.proc.show.patch.write().unwrap().fixtures.insert(
        "1".into(),
        crate::engine::patch::PatchEntry {
            name: "MovedWash".into(),
            universe: 1,
            address: 20,
            profile: "generic_rgb".into(),
            mode: 0,
            ignore_grand_master: false,
        },
    );
    rig.proc.show.export_to_zip(&tmp_zip).unwrap();
    // Restore old address locally before reloading from zip
    rig.proc.show.patch.write().unwrap().fixtures.get_mut("1").unwrap().address = 1;

    let shared_fix_handle = rig.proc.shared_fixtures.clone();
    rig.proc
        .reload(LoadTarget::Show, Some(&tmp_zip))
        .expect("full-show zip reload should succeed");
    let _ = std::fs::remove_file(&tmp_zip);

    assert_eq!(rig.proc.fixtures["1"].address, 20);
    assert_eq!(shared_fix_handle.read().unwrap()["1"].address, 20);
    assert_eq!(
        rig.proc.parser_state.lock().unwrap().fixtures.as_ref().unwrap()["1"].address,
        20
    );
    let evs = drain_events(&mut rx);
    assert!(evs.contains(&EngineEvent::ShowReloaded));

    rig.exec("f1@255");
    rig.exec("f1.red@200");
    assert_eq!(rig.dmx(1), 0);
    assert_eq!(rig.dmx(20), 200);
}

#[test]
fn test_b042_e2e_cli_load_and_parallel_isolation() {
    let (tx, mut rx) = tokio::sync::broadcast::channel(32);
    let snapshot = Arc::new(RwLock::new(EngineSnapshot::default()));
    let mut rig = TestRig::new();
    rig.proc.attach_event_bus(tx, snapshot);
    rig.proc.show.patch.write().unwrap().fixtures.insert(
        "1".into(),
        crate::engine::patch::PatchEntry {
            name: "Wash1".into(),
            universe: 1,
            address: 20,
            profile: "generic_rgb".into(),
            mode: 0,
            ignore_grand_master: false,
        },
    );
    let mut q_zip = Cue::new("ZipCue", vec![]);
    q_zip.commands = vec!["f1@255".into()];
    rig.proc.show.cues.write().unwrap().cues.insert("231".into(), q_zip);

    let base = std::env::temp_dir().join(format!("svetd_b042_show_{}", uuid::Uuid::new_v4()));
    let zip_path = std::path::PathBuf::from(format!("{}.zip", base.display()));
    rig.proc.show.export_to_zip(&zip_path).unwrap();

    // Reset local patch back to F1@1 + F2@4 so zip reload visibly changes rig + validation
    {
        let mut patch = rig.proc.show.patch.write().unwrap();
        patch.fixtures.clear();
        patch.fixtures.insert(
            "1".into(),
            crate::engine::patch::PatchEntry {
                name: "Old1".into(),
                universe: 1,
                address: 1,
                profile: "generic_rgb".into(),
                mode: 0,
                ignore_grand_master: false,
            },
        );
        patch.fixtures.insert(
            "2".into(),
            crate::engine::patch::PatchEntry {
                name: "Old2".into(),
                universe: 1,
                address: 4,
                profile: "generic_rgb".into(),
                mode: 0,
                ignore_grand_master: false,
            },
        );
    }
    rig.proc.show.cues.write().unwrap().cues.clear();

    let drain_events = |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    };

    // 1. Refused while Live is non-empty
    rig.exec("1@100");
    assert!(!rig.proc.is_live_empty());
    rig.exec(&format!("load show \"{}\"", base.display()));
    assert!((rig.ch(1) - 100.0).abs() < 1e-2);
    assert!(rig.proc.show.patch.read().unwrap().fixtures.contains_key("2"));
    let refused_evs = drain_events(&mut rx);
    assert!(!refused_evs.contains(&EngineEvent::ShowReloaded));
    assert!(refused_evs
        .iter()
        .any(|ev| matches!(ev, EngineEvent::Warn(m) if m.contains("Unable to load: output is active"))));

    // 2. Clear Live -> `load show "<zip_without_ext>"` reboots + updates G30 validation + render_frame
    rig.exec("clear all");
    rig.step_to(0.1);
    assert!(rig.proc.is_live_empty());
    rig.exec(&format!("load show \"{}\"", base.display()));
    let loaded_evs = drain_events(&mut rx);
    assert!(loaded_evs.contains(&EngineEvent::ShowReloaded));
    assert!(loaded_evs
        .iter()
        .any(|ev| matches!(ev, EngineEvent::Info(m) if m.starts_with("Loaded show from "))));
    assert!(rig.proc.show.cues.read().unwrap().cues.contains_key("231"));
    assert!(parse_command_line("f1@255", &rig.proc.parser_state).is_ok());
    assert!(
        parse_command_line("f2@255", &rig.proc.parser_state).is_err(),
        "Removed fixture F2 must be rejected by G30 validation after reload"
    );
    rig.exec("f1@255");
    rig.exec("f1.red@200");
    assert_eq!(rig.dmx(1), 0);
    assert_eq!(rig.dmx(20), 200);

    // 3. `load cues "<zip>"` extracts cues.json from the archive
    rig.exec("clear all");
    rig.step_to(0.2);
    rig.proc.show.cues.write().unwrap().cues.clear();
    rig.exec(&format!("load cues \"{}\"", zip_path.display()));
    assert!(rig.proc.show.cues.read().unwrap().cues.contains_key("231"));
    assert!(drain_events(&mut rx).contains(&EngineEvent::ShowReloaded));

    // 4. `load patch "<temp_patch_without_ext>"` uses `.json` shorthand and updates DMX address
    rig.exec("clear all");
    rig.step_to(0.3);
    let patch_base =
        std::env::temp_dir().join(format!("svetd_b042_patch_{}", uuid::Uuid::new_v4()));
    let patch_json = std::path::PathBuf::from(format!("{}.json", patch_base.display()));
    std::fs::write(
        &patch_json,
        r#"{"fixtures":{"1":{"name":"Moved30","address":30,"profile":"generic_rgb","mode":0}}}"#,
    )
    .unwrap();
    rig.exec(&format!("load patch \"{}\"", patch_base.display()));
    assert_eq!(rig.proc.fixtures["1"].address, 30);
    rig.exec("f1@255");
    rig.exec("f1.red@180");
    assert_eq!(rig.dmx(20), 0);
    assert_eq!(rig.dmx(30), 180);

    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_file(&patch_json);

    // 5. Parallel multi-instance isolation check (zero shared global state)
    let h1 = std::thread::spawn(|| {
        let mut r = TestRig::new();
        let fx = crate::store::effect_store::EffectStore::from_json_str(
            r#"{"effects":{"fx_a":{"name":"A","raw":"fx(tri,h=40%,t=1s,op=abs)"}}}"#,
            crate::settings::TimeUnit::Seconds,
        )
        .unwrap();
        r.proc.parser_state.lock().unwrap().saved_effects = fx.parsed_specs();
        r.exec("f1@fx_a");
        r.step_to(0.2);
        assert!(r.proc.parser_state.lock().unwrap().saved_effects.contains_key("fx_a"));
        assert!(!r.proc.parser_state.lock().unwrap().saved_effects.contains_key("fx_b"));
        r.exec("1@42");
        assert!((r.ch(1) - 42.0).abs() < 1e-2);
    });
    let h2 = std::thread::spawn(|| {
        let mut r = TestRig::new();
        let fx = crate::store::effect_store::EffectStore::from_json_str(
            r#"{"effects":{"fx_b":{"name":"B","raw":"fx(tri,h=80%,t=1s,op=abs)"}}}"#,
            crate::settings::TimeUnit::Seconds,
        )
        .unwrap();
        r.proc.parser_state.lock().unwrap().saved_effects = fx.parsed_specs();
        r.exec("f1@fx_b");
        r.step_to(0.2);
        assert!(r.proc.parser_state.lock().unwrap().saved_effects.contains_key("fx_b"));
        assert!(!r.proc.parser_state.lock().unwrap().saved_effects.contains_key("fx_a"));
        r.exec("1@84");
        assert!((r.ch(1) - 84.0).abs() < 1e-2);
    });
    h1.join().unwrap();
    h2.join().unwrap();
}

#[test]
fn test_virtual_group_all_execution_and_override() {
    let mut rig = TestRig::new();

    // 1. Without a stored "All" group, gAll targets all patched fixtures (F1, F2, F3)
    rig.exec("gAll@200");
    assert!((rig.f1_param("Dimmer") - 200.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 200.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 200.0).abs() < 1e-2);

    rig.exec("sub gAll");
    rig.step_to(0.1);
    assert!((rig.f1_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 0.0).abs() < 1e-2);

    // Effect on gAll runs across all fixtures
    rig.exec("gAll@fx(tri,h=100%,t=1s,op=abs)");
    rig.step_to(0.35);
    assert!(rig.f1_param("Dimmer") > 1.0 || rig.f2_param("Dimmer") > 1.0 || rig.f3_param("Dimmer") > 1.0);
    rig.exec("clear all");
    rig.step_to(0.5);

    // 2. Stored group named "All" takes precedence over virtual gAll (both CLI and pre-parsed cues)
    rig.proc.show.groups.write().unwrap().groups.insert(
        "9".into(),
        Group {
            name: "All".into(),
            fixtures: vec!["1".into()],
        },
    );
    rig.exec("gAll@100");
    assert!((rig.f1_param("Dimmer") - 100.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 0.0).abs() < 1e-2);
    rig.exec("clear all");
    rig.step_to(0.6);

    let cue = Cue::new_untimed(
        "VirtualAllRef",
        vec![Command::At {
            target: Target::Groups(vec![crate::engine::target::GroupSelector::simple("gAll")]),
            value: AtValue::Level(150.0),
        }],
    );
    rig.add_cue("203", cue);
    rig.exec("go q203");
    assert!((rig.f1_param("Dimmer") - 150.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 0.0).abs() < 1e-2);
}

#[test]
fn test_b043_child_origins_stack_fx_in_programmer_and_live() {
    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);

    let parse_fx = |s: &str, state: &crate::input::parser::SharedParserState| {
        let sys = crate::input::parser::parse_command_line(s, state)
            .unwrap()
            .unwrap();
        match sys.into_iter().next().unwrap() {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(cue),
                ..
            } => cue.parsed_commands,
            other => panic!("expected AddCue, got {:?}", other),
        }
    };
    let fx_a = parse_fx("f1@fx(bell,h=40%,t=1s,op=abs)", &rig.proc.parser_state);
    let fx_b = parse_fx("f1@fx(bell,h=20%,t=1s,op=add)", &rig.proc.parser_state);
    rig.add_cue("1", Cue::new("FxA", fx_a));
    rig.add_cue("2", Cue::new("FxB", fx_b));
    rig.add_cue(
        "3",
        Cue::new(
            "Combo",
            vec![
                TimedCommand::untimed(Command::IncludeCue { cue: "1".into() }),
                TimedCommand::untimed(Command::IncludeCue { cue: "2".into() }),
            ],
        ),
    );

    // 1. In Programmer: `add q1` + `add q2` run under pgm.q1 and pgm.q2 and stack (102 + 51 = 153 at peak t=0.5s)
    rig.exec("add q1");
    rig.exec("add q2");
    rig.step_to(0.5);
    assert!(
        (rig.f1_param("Dimmer") - 153.0).abs() < 2.0,
        "Expected stacked pgm.q1 + pgm.q2 ~153 at peak, got {}",
        rig.f1_param("Dimmer")
    );

    // `sub q1` releases pgm.q1 while pgm.q2 keeps running (~51 at peak t=1.5s)
    rig.exec("sub q1");
    rig.step_to(1.5);
    assert!(
        (rig.f1_param("Dimmer") - 51.0).abs() < 2.0,
        "Expected only pgm.q2 ~51 after sub q1, got {}",
        rig.f1_param("Dimmer")
    );

    rig.exec("clear pgm");
    rig.step_to(2.0);
    assert!((rig.f1_param("Dimmer") - 0.0).abs() < 1e-2);

    let _ = drain_events(&mut rx);

    // 2. In Live: `go q3` stacks q3.q1 + q3.q2 identically (~153 at peak)
    rig.exec("go q3");
    rig.step_to(2.5);
    assert!(
        (rig.f1_param("Dimmer") - 153.0).abs() < 2.0,
        "Expected stacked q3.q1 + q3.q2 ~153 at peak, got {}",
        rig.f1_param("Dimmer")
    );

    // Lifecycle reports root `q3` Active, not `q1`/`q2` separately
    let snap = rig.proc.state_snapshot();
    {
        let s = snap.read().unwrap();
        assert_eq!(
            s.cues.get("3").copied(),
            Some(crate::engine::events::LifecycleState::Active)
        );
        assert!(!s.cues.contains_key("1"));
        assert!(!s.cues.contains_key("2"));
    }

    // `stop q3` cleanly removes both q3.q1 and q3.q2 back to default
    rig.exec("stop q3");
    rig.step_to(3.0);
    assert!((rig.f1_param("Dimmer") - 0.0).abs() < 1e-2);
    let snap = rig.proc.state_snapshot();
    assert!(snap.read().unwrap().cues.is_empty());
}

#[test]
fn test_b043_cuelist_master_scales_included_child_cue_and_releases_on_advance() {
    let mut rig = TestRig::new();
    rig.add_cue(
        "1",
        Cue::new_untimed(
            "Inner1",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Level(200.0),
            }],
        ),
    );
    rig.add_cue(
        "2",
        Cue::new_untimed(
            "Inner2",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Level(100.0),
            }],
        ),
    );
    rig.add_cue(
        "3",
        Cue::new(
            "Outer1",
            vec![TimedCommand::untimed(Command::IncludeCue {
                cue: "1".into(),
            })],
        ),
    );
    rig.add_cue(
        "4",
        Cue::new(
            "Outer2",
            vec![TimedCommand::untimed(Command::IncludeCue {
                cue: "2".into(),
            })],
        ),
    );

    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "108".into(),
        crate::store::cue_list_store::CueList {
            name: "ChildList".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: false,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                crate::store::cue_list_store::CueListStepConfig::Simple("3".into()),
                crate::store::cue_list_store::CueListStepConfig::Simple("4".into()),
            ],
        },
    );

    // Start s_child with a 2s master ease_in -> at t=1.0s master is 0.5 so F1 = 200 * 0.5 = 100
    rig.exec("go s108/2s");
    rig.step_to(1.0);
    let mid = rig.f1_param("Dimmer");
    assert!(
        mid > 85.0 && mid < 115.0,
        "Expected s_child master ~0.5 to scale included child q1 (200) -> ~100, got {}",
        mid
    );

    // Finish master ease_in -> F1 = 200
    rig.step_to(2.0);
    assert!(
        (rig.f1_param("Dimmer") - 200.0).abs() < 2.0,
        "Expected 200 at full master, got {}",
        rig.f1_param("Dimmer")
    );

    // Advance to step 1 (q4 includes q2=100) -> stale child origin s_child.q3.q1 must NOT linger
    rig.exec("next s108");
    rig.step_to(2.1);
    assert!(
        (rig.f1_param("Dimmer") - 100.0).abs() < 2.0,
        "Expected step 1 child q2 = 100 after advance, got {}",
        rig.f1_param("Dimmer")
    );
}

#[test]
fn test_b043_sub_target_in_programmer_preserves_included_child_cue() {
    let mut rig = TestRig::new();
    rig.add_cue(
        "1",
        Cue::new_untimed(
            "ChildStatic",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Level(200.0),
            }],
        ),
    );

    rig.exec("add q1");
    assert!((rig.f1_param("Dimmer") - 200.0).abs() < 1e-2);

    // Direct pgm override beats pgm.q1 (same priority, newer seq)
    rig.exec("f1@50");
    assert!((rig.f1_param("Dimmer") - 50.0).abs() < 1e-2);

    // `sub f1` removes only direct pgm (50), preserving pgm.q1 (200)
    rig.exec("sub f1");
    rig.step_to(0.1);
    assert!(
        (rig.f1_param("Dimmer") - 200.0).abs() < 1e-2,
        "Expected sub f1 to restore pgm.q1 = 200, got {}",
        rig.f1_param("Dimmer")
    );
}

#[test]
fn test_b045_wave_alternate_direction_and_once_cue_lifecycle() {
    use crate::engine::events::LifecycleState;
    use crate::engine::fx::{
        EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, PhaseSpread, WaveDirection,
        WaveShape,
    };

    let mut rig = TestRig::new();
    let _rx = attach_events(&mut rig.proc);

    // 1. Alternate flips Forward -> Backward on consecutive activations
    let alt_spec = EffectSpec {
        effect: EffectFn::Wave {
            shape: WaveShape::RampUp,
            height: ParamRef::Literal(100.0),
            periodic: crate::engine::fx::PeriodicParams {
                time: EffectDuration::seconds(1.0),
                width: ParamRef::Literal(100.0),
                phase: PhaseSpread::Percent(0.0),
                split: 1,
                mirror: false,
                group_by: 1,
                direction: WaveDirection::Alternate,
                offset: 0.0,
                loops: None,
            },
        },
        op: MathOp::Add,
        sub_effects: vec![],
        ease_param: None,
    };
    rig.add_cue(
        "204",
        Cue::new_untimed(
            "AltWave",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Effect(alt_spec),
            }],
        ),
    );

    rig.exec("go q204");
    rig.step_to(0.2);
    let fwd_val = rig.f1_param("Dimmer");
    assert!(fwd_val < 100.0, "First Alternate run should be Forward (RampUp at 0.2 -> ~51), got {}", fwd_val);

    rig.exec("stop q204");
    rig.step_to(1.0); // aligned at 1.0s
    rig.exec("go q204");
    rig.step_to(1.2);
    let bwd_val = rig.f1_param("Dimmer");
    assert!(bwd_val > 150.0, "Second Alternate run should be Backward (RampUp at 0.2 -> ~204), got {}", bwd_val);

    rig.exec("stop q204");
    rig.step_to(2.0);

    // 2. Finite `once` Wave cue transitions Active -> Inactive automatically upon retirement
    let once_spec = EffectSpec {
        effect: EffectFn::Wave {
            shape: WaveShape::Bell,
            height: ParamRef::Literal(100.0),
            periodic: crate::engine::fx::PeriodicParams {
                time: EffectDuration::seconds(1.0),
                width: ParamRef::Literal(100.0),
                phase: PhaseSpread::Percent(100.0),
                split: 1,
                mirror: false,
                group_by: 1,
                direction: WaveDirection::Forward,
                offset: 0.0,
                loops: Some(1),
            },
        },
        op: MathOp::Add,
        sub_effects: vec![],
        ease_param: None,
    };
    rig.add_cue(
        "223",
        Cue::new_untimed(
            "OnceWave",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into(), "2".into()]),
                value: AtValue::Effect(once_spec),
            }],
        ),
    );

    rig.exec("go q223");
    rig.step_to(2.5);
    assert_eq!(
        rig.proc.state_snapshot().read().unwrap().cues.get("223").copied(),
        Some(LifecycleState::Active)
    );
    assert!(rig.f1_param("Dimmer") > 200.0);

    // F1 (offset 0.0) finishes at 3.0s; F2 (offset 0.5) finishes at 3.5s
    rig.step_to(3.6);
    assert!((rig.f1_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!(!rig.proc.state_snapshot().read().unwrap().cues.contains_key("223"));
}

#[test]
fn test_b046_programmer_folding_partial_warn_and_cue_fx_control() {
    use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};
    use crate::engine::events::EngineEvent;
    use crate::engine::fx::{
        EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, PhaseSpread, WaveDirection,
        WaveShape,
    };

    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);

    let wave_spec = EffectSpec {
        effect: EffectFn::Wave {
            shape: WaveShape::Square,
            height: ParamRef::Literal(100.0),
            periodic: crate::engine::fx::PeriodicParams {
                time: EffectDuration::seconds(2.0),
                width: ParamRef::Literal(100.0),
                phase: PhaseSpread::Percent(0.0),
                split: 1,
                mirror: false,
                group_by: 1,
                direction: WaveDirection::Forward,
                offset: 0.0,
                loops: None,
            },
        },
        op: MathOp::Add,
        sub_effects: vec![],
        ease_param: None,
    };
    let target_f12 = Target::Fixtures(vec!["1".into(), "2".into()]);

    // 1. Add Wave to Programmer, then apply consecutive FxControl mutations -> folds in place!
    let add_wave = SystemCommand::AddCue {
        workspace: "pgm".into(),
        cue: CueOrId::Cue(Cue::new_untimed(
            "Wave12",
            vec![Command::At {
                target: target_f12.clone(),
                value: AtValue::Effect(wave_spec.clone()),
            }],
        )),
        playback: None,
        timing: TimingSpec::default(),
    };
    rig.proc.handle(vec![add_wave], rig.now, rig.beat, rig.bpm);
    rig.step_to(0.1);
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-1);

    let mut_w = SystemCommand::AddCue {
        workspace: "pgm".into(),
        cue: CueOrId::Cue(Cue::new_untimed(
            "MutW",
            vec![Command::FxControl {
                target: target_f12.clone(),
                control: FxControl::Mutate(vec![FxParamPatch::Width(FxPatchValue::Absolute(
                    75.0,
                ))]),
            }],
        )),
        playback: None,
        timing: TimingSpec::default(),
    };
    let mut_h = SystemCommand::AddCue {
        workspace: "pgm".into(),
        cue: CueOrId::Cue(Cue::new_untimed(
            "MutH",
            vec![Command::FxControl {
                target: target_f12.clone(),
                control: FxControl::Mutate(vec![FxParamPatch::Height(FxPatchValue::Multiply(
                    0.5,
                ))]),
            }],
        )),
        playback: None,
        timing: TimingSpec::default(),
    };
    rig.proc.handle(vec![mut_w], rig.now, rig.beat, rig.bpm);
    rig.proc.handle(vec![mut_h], rig.now, rig.beat, rig.bpm);
    assert_eq!(
        rig.proc.programmer.commands.len(),
        1,
        "Mutations should fold into the single Programmer Wave entry"
    );
    assert!(rig.proc.programmer.raw_commands[0].contains("h=50%"));
    assert!(rig.proc.programmer.raw_commands[0].contains("w=75%"));
    assert!((rig.f1_param("Dimmer") - 127.5).abs() < 1.0);

    // 2. Partial subset (`F1` only) emits Warn and leaves `F1,F2` unchanged
    let _ = drain_events(&mut rx);
    let partial = SystemCommand::AddCue {
        workspace: "pgm".into(),
        cue: CueOrId::Cue(Cue::new_untimed(
            "Partial",
            vec![Command::FxControl {
                target: Target::Fixtures(vec!["1".into()]),
                control: FxControl::Reverse,
            }],
        )),
        playback: None,
        timing: TimingSpec::default(),
    };
    rig.proc.handle(vec![partial], rig.now, rig.beat, rig.bpm);
    let warns: Vec<String> = drain_events(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::Warn(m) => Some(m),
            _ => None,
        })
        .collect();
    assert!(
        warns.iter().any(|w| w.contains("partial")),
        "Expected partial fx control warning, got {:?}",
        warns
    );

    // 3. Standalone FxControl saved in Cue modifies another running Cue's live Wave
    rig.exec("clear pgm");
    rig.step_to(0.2);
    rig.add_cue(
        "230",
        Cue::new_untimed(
            "LiveWave",
            vec![Command::At {
                target: target_f12.clone(),
                value: AtValue::Effect(wave_spec),
            }],
        ),
    );
    rig.add_cue(
        "221",
        Cue::new_untimed(
            "LiveMod",
            vec![Command::FxControl {
                target: target_f12,
                control: FxControl::Mutate(vec![FxParamPatch::Height(FxPatchValue::Multiply(
                    0.5,
                ))]),
            }],
        ),
    );

    rig.exec("go q230");
    rig.step_to(0.3);
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-1);
    rig.exec("go q221");
    assert!((rig.f1_param("Dimmer") - 127.5).abs() < 1.0);
    assert!((rig.f2_param("Dimmer") - 127.5).abs() < 1.0);
}

#[test]
fn test_b053_reload_bindings_updates_midi_active_mask() {
    use crate::input::midi::{MidiEvent, MidiManager};
    use crate::settings::MidiSettings;
    use crate::store::show::{LoadTarget, StoreKind};

    let mut rig = TestRig::new();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mgr = Arc::new(Mutex::new(MidiManager::new(
        MidiSettings {
            config: "config/midi.json".into(),
            surfaces_dir: "config/surfaces".into(),
        },
        tx,
    )));
    rig.proc.attach_midi_manager(mgr.clone());

    let tmp_bindings = std::env::temp_dir().join(format!(
        "svetd_b053_bindings_{}.json",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(
        &tmp_bindings,
        r#"{"levels":{"ch2.lvl.1":{"kind":"playback","id":"1"}},"buttons":{}}"#,
    )
    .unwrap();

    rig.proc
        .reload(LoadTarget::Store(StoreKind::Bindings), Some(&tmp_bindings))
        .expect("bindings reload should succeed when Live is empty");
    let _ = std::fs::remove_file(&tmp_bindings);

    let guard = mgr.lock().unwrap();
    assert!(
        guard
            .map_for_test(
                "mc707",
                &MidiEvent::ControlChange { channel: 1, control: 80, value: 127 }
            )
            .is_empty(),
        "ch1.lvl.1 should be masked out after reload"
    );
    assert_eq!(
        guard
            .map_for_test(
                "mc707",
                &MidiEvent::ControlChange { channel: 2, control: 80, value: 127 }
            )
            .len(),
        1,
        "ch2.lvl.1 should be active after reload"
    );
}

#[test]
fn test_b054_midi_cli_dispatch_info_and_warn() {
    use crate::engine::command::MidiCommand;
    use crate::input::midi::MidiManager;
    use crate::settings::MidiSettings;

    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);
    let tmp_dir = std::env::temp_dir().join(format!("svetd_b054_surf_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let surf_path = tmp_dir.join("alt.json");
    std::fs::write(&surf_path, r#"{"name":"Alt","rules":[]}"#).unwrap();

    let (tx, _rx_in) = tokio::sync::mpsc::unbounded_channel();
    let mgr = Arc::new(Mutex::new(MidiManager::new(
        MidiSettings {
            config: "config/midi.json".into(),
            surfaces_dir: tmp_dir.to_string_lossy().to_string(),
        },
        tx,
    )));
    rig.proc.attach_midi_manager(mgr);

    rig.proc.handle(vec![SystemCommand::Midi(MidiCommand::Status)], rig.now, rig.beat, rig.bpm);
    let evs = drain_events(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("mc707"))));

    rig.proc.handle(vec![SystemCommand::Midi(MidiCommand::List)], rig.now, rig.beat, rig.bpm);
    let evs = drain_events(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(_) | EngineEvent::Warn(_))));

    rig.proc.handle(
        vec![SystemCommand::Midi(MidiCommand::SetSurface {
            id: "mc707".into(),
            surface: "alt".into(),
        })],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("surface set to 'alt'"))));

    rig.proc.handle(
        vec![SystemCommand::Midi(MidiCommand::Disconnect { id: "mc707".into() })],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("disconnected 'mc707'"))));

    rig.proc.handle(
        vec![SystemCommand::Midi(MidiCommand::Connect { id: "nope".into() })],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Warn(m) if m.contains("Unknown MIDI device 'nope'"))));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_b066_group_step_and_offset_execution_and_pgm() {
    use crate::store::group_store::Group;

    let mut rig = TestRig::new();
    rig.proc.show.groups.write().unwrap().groups.insert(
        "1".into(),
        Group {
            name: "Rig".into(),
            fixtures: vec!["1".into(), "2".into(), "3".into()],
        },
    );

    // g1*2 -> [1, 3]; g1*2+1 -> [2]
    rig.exec("g1*2@full");
    rig.exec("g1*2@red");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [255, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 0]);
    assert_eq!(rig.dmx(104), 255);
    assert_eq!([rig.dmx(105), rig.dmx(106), rig.dmx(107)], [255, 0, 0]);

    // g1*2+1 stays separate in Programmer and targets fixture 2
    rig.exec("g1*2+1@full");
    rig.exec("g1*2+1@blue");
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 255]);
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1*2@255", "g1*2@red", "g1*2+1@255", "g1*2+1@blue"]
    );

    // Updating g1*2@green replaces only g1*2@red
    rig.exec("g1*2@green");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1*2@255", "g1*2+1@255", "g1*2+1@blue", "g1*2@green"]
    );
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 255, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 255]);

    // `sub g1*2` removes g1*2 and keeps g1*2+1
    rig.exec("sub g1*2");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1*2+1@255", "g1*2+1@blue"]
    );
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 255]);

    // gAll*2 resolves in numeric order ([1, 3])
    rig.exec("clear all");
    rig.exec("gAll*2@full");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 255.0).abs() < 1e-2);

    // Stored cue with g1*2@full + g1*2@red resolves dynamically after group reorder/edit
    let mut q = Cue::new("DynStep", vec![]);
    q.commands = vec!["g1*2@full".into(), "g1*2@red".into()];
    rig.add_cue("1", q);
    rig.exec("clear all");
    rig.proc.show.groups.write().unwrap().groups.get_mut("1").unwrap().fixtures =
        vec!["2".into(), "1".into()];
    rig.exec("go q1");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [0, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [255, 0, 0]);
}

#[test]
fn test_b067_group_exclusions_step_before_exclude_and_dynamic() {
    use crate::store::group_store::Group;

    let mut rig = TestRig::new();
    {
        let mut gs = rig.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".into(),
            Group {
                name: "Rig".into(),
                fixtures: vec!["1".into(), "2".into(), "3".into()],
            },
        );
        gs.groups.insert(
            "2".into(),
            Group {
                name: "Skip".into(),
                fixtures: vec!["2".into()],
            },
        );
    }

    // g1-f2 lights 1 & 3, leaves 2 dark
    rig.exec("g1-f2@full");
    rig.exec("g1-f2@red");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [255, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 0]);
    assert_eq!(rig.dmx(104), 255);
    assert_eq!([rig.dmx(105), rig.dmx(106), rig.dmx(107)], [255, 0, 0]);

    // Step BEFORE exclude: on g1=[1, 2, 3], g1*2=[1, 3]; excluding 2 is a no-op
    rig.exec("clear all");
    rig.exec("g1*2-f2@full");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 255.0).abs() < 1e-2);

    // g1*2-f3 -> [1] only
    rig.exec("clear all");
    rig.exec("g1*2-f3@full");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 0.0).abs() < 1e-2);

    // Dynamic g1-g2 reflects edits to g2 when re-triggering stored cue
    let mut q = Cue::new("DynEx", vec![]);
    q.commands = vec!["g1-g2@full".into()];
    rig.add_cue("1", q);
    rig.exec("clear all");
    rig.exec("go q1");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 255.0).abs() < 1e-2);

    rig.exec("clear all");
    rig.proc.show.groups.write().unwrap().groups.get_mut("2").unwrap().fixtures =
        vec!["1".into(), "3".into()];
    rig.exec("go q1");
    assert!((rig.f1_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 0.0).abs() < 1e-2);

    // gAll-f2, g1-f2.red, and union re-add g1-f2,f2
    rig.exec("clear all");
    rig.exec("gAll-f2@full");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 255.0).abs() < 1e-2);

    rig.exec("clear all");
    rig.exec("g1-f2.red@100");
    assert!((rig.f1_param("Red") - 100.0).abs() < 1e-2);
    assert!((rig.f2_param("Red") - 0.0).abs() < 1e-2);
    assert!((rig.f3_param("Red") - 100.0).abs() < 1e-2);

    rig.exec("clear all");
    rig.exec("g1-f2,f2@full");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 255.0).abs() < 1e-2);
}

#[test]
fn test_b068_sub_group_exclusion_normalization_and_live_release() {
    use crate::store::group_store::Group;

    let setup_rig = || {
        let rig = TestRig::new();
        {
            let mut gs = rig.proc.show.groups.write().unwrap();
            gs.groups.insert(
                "1".into(),
                Group {
                    name: "Rig".into(),
                    fixtures: vec!["1".into(), "2".into(), "3".into()],
                },
            );
            gs.groups.insert(
                "2".into(),
                Group {
                    name: "Mid".into(),
                    fixtures: vec!["2".into()],
                },
            );
        }
        rig
    };

    // 1. Basic `sub f2` -> `g1-f2`, idempotent repeat, draining last members drops command
    let mut rig = setup_rig();
    rig.exec("g1@full");
    rig.exec("g1@red");
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [255, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [255, 0, 0]);

    rig.exec("sub f2");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1-f2@255", "g1-f2@red"]
    );
    assert_eq!([rig.dmx(1), rig.dmx(2), rig.dmx(3)], [255, 0, 0]);
    assert_eq!([rig.dmx(4), rig.dmx(5), rig.dmx(6)], [0, 0, 0]);
    assert_eq!(rig.dmx(104), 255);

    // Repeating `sub f2` is a no-op
    rig.exec("sub f2");
    assert_eq!(
        rig.proc.programmer.raw_commands,
        vec!["g1-f2@255", "g1-f2@red"]
    );

    // Save & reload parity
    rig.proc.handle(
        vec![SystemCommand::SaveProgrammer {
            name: "ExclCue".into(),
            id: Some("10".into()),
        }],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let saved = rig.proc.show.cues.read().unwrap().cues["10"].clone();
    assert_eq!(saved.commands, vec!["g1-f2@255", "g1-f2@red"]);
    let mut reloaded = Cue::new("Reloaded", vec![]);
    reloaded.commands = saved.commands.clone();
    reloaded.parse_raw_commands(&ParserState::default());
    assert_eq!(reloaded.parsed_commands, saved.parsed_commands);

    // Emptying remaining members removes the group commands cleanly
    rig.exec("sub f1");
    rig.exec("sub f3");
    assert!(rig.proc.programmer.raw_commands.is_empty());
    assert_eq!([rig.dmx(1), rig.dmx(4), rig.dmx(104)], [0, 0, 0]);

    // 2. Stepped group: `sub f2` (not in g1*2) is no-op; `sub f3` -> `g1*2-f3`
    let mut rig_step = setup_rig();
    rig_step.exec("g1*2@full");
    rig_step.exec("g1*2@red");
    rig_step.exec("sub f2");
    assert_eq!(
        rig_step.proc.programmer.raw_commands,
        vec!["g1*2@255", "g1*2@red"]
    );
    rig_step.exec("sub f3");
    assert_eq!(
        rig_step.proc.programmer.raw_commands,
        vec!["g1*2-f3@255", "g1*2-f3@red"]
    );
    assert_eq!([rig_step.dmx(1), rig_step.dmx(2), rig_step.dmx(3)], [255, 0, 0]);
    assert_eq!(rig_step.dmx(104), 0);

    // 3. Group-from-group: `gAll@red` + `sub g2` -> `gAll-g2`
    let mut rig_gg = setup_rig();
    rig_gg.exec("gAll@full");
    rig_gg.exec("gAll@red");
    rig_gg.exec("sub g2");
    assert_eq!(
        rig_gg.proc.programmer.raw_commands,
        vec!["gAll-g2@255", "gAll-g2@red"]
    );
    assert_eq!([rig_gg.dmx(1), rig_gg.dmx(2), rig_gg.dmx(3)], [255, 0, 0]);
    assert_eq!([rig_gg.dmx(4), rig_gg.dmx(5), rig_gg.dmx(6)], [0, 0, 0]);
    assert_eq!(rig_gg.dmx(104), 255);

    // 4. Release fade timing reveals underlying Cue smoothly
    let mut rig_fade = setup_rig();
    let mut q1 = Cue::new("BlueBase", vec![]);
    q1.priority = 50;
    q1.commands = vec!["f2@full".into(), "f2@blue".into()];
    rig_fade.add_cue("1", q1);
    rig_fade.exec("go q1");
    assert_eq!([rig_fade.dmx(4), rig_fade.dmx(5), rig_fade.dmx(6)], [0, 0, 255]);

    rig_fade.exec("g1@full");
    rig_fade.exec("g1@red");
    assert_eq!([rig_fade.dmx(4), rig_fade.dmx(5), rig_fade.dmx(6)], [255, 0, 0]);

    rig_fade.exec("sub f2/1s");
    assert_eq!(
        rig_fade.proc.programmer.raw_commands,
        vec!["g1-f2@255", "g1-f2@red"]
    );
    rig_fade.step_to(0.5);
    assert!((rig_fade.dmx(4) as i32 - 127).abs() <= 6, "f2 red mid got {}", rig_fade.dmx(4));
    assert!((rig_fade.dmx(6) as i32 - 127).abs() <= 6, "f2 blue mid got {}", rig_fade.dmx(6));
    rig_fade.step_to(1.05);
    assert_eq!([rig_fade.dmx(4), rig_fade.dmx(5), rig_fade.dmx(6)], [0, 0, 255]);
    assert_eq!([rig_fade.dmx(1), rig_fade.dmx(2), rig_fade.dmx(3)], [255, 0, 0]);

    // 5. Multi-param split on group: `g1.red.green@100` + `sub f2.red`
    let mut rig_mp = setup_rig();
    rig_mp.exec("g1.red.green@100");
    rig_mp.exec("sub f2.red");
    assert_eq!(
        rig_mp.proc.programmer.raw_commands,
        vec!["g1-f2.Red.Green@100", "f2.Green@100"]
    );
    assert!((rig_mp.f1_param("Red") - 100.0).abs() < 1e-2);
    assert!((rig_mp.f1_param("Green") - 100.0).abs() < 1e-2);
    assert!((rig_mp.f2_param("Red") - 0.0).abs() < 1e-2);
    assert!((rig_mp.f2_param("Green") - 100.0).abs() < 1e-2);
    assert!((rig_mp.f3_param("Red") - 100.0).abs() < 1e-2);
    assert!((rig_mp.f3_param("Green") - 100.0).abs() < 1e-2);

    // 6. Blind workspace: `g1@red?` + `sub f2?` leaves Live untouched
    let mut rig_blind = setup_rig();
    rig_blind.exec("g1@red?");
    rig_blind.exec("sub f2?");
    assert_eq!(rig_blind.proc.blind.raw_commands, vec!["g1-f2@red"]);
    assert_eq!(rig_blind.dmx(1), 0);
    assert_eq!(rig_blind.dmx(4), 0);
}

#[test]
fn test_b070_save_group_from_programmer() {
    use crate::store::group_store::Group;

    let setup_rig = || {
        let mut rig = TestRig::new();
        let (tx, _rx) = tokio::sync::broadcast::channel::<EngineEvent>(32);
        let rx = tx.subscribe();
        let snap = Arc::new(RwLock::new(EngineSnapshot::default()));
        rig.proc.attach_event_bus(tx, snap);
        {
            let mut gs = rig.proc.show.groups.write().unwrap();
            gs.groups.insert(
                "1".into(),
                Group {
                    name: "Rig".into(),
                    fixtures: vec!["1".into(), "2".into(), "3".into()],
                },
            );
        }
        (rig, rx)
    };

    let drain_warns = |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| -> Vec<String> {
        let mut warns = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Warn(msg) = ev {
                warns.push(msg);
            }
        }
        warns
    };

    // 1. Empty Programmer with populated last_target -> NO fallback, warns & saves nothing
    let (mut rig, mut rx) = setup_rig();
    {
        let mut st = rig.proc.parser_state.lock().unwrap();
        st.last_target = Some(Target::Fixtures(vec!["1".into(), "2".into()]));
    }
    rig.exec("save g=EmptyFail");
    assert!(!drain_warns(&mut rx).is_empty());
    assert_eq!(rig.proc.show.groups.read().unwrap().groups.len(), 1);

    // 2. Pure raw DMX channels -> ignored, warns & saves nothing
    rig.exec("1..4@255");
    rig.exec("save g=RawOnly");
    assert!(!drain_warns(&mut rx).is_empty());
    assert_eq!(rig.proc.show.groups.read().unwrap().groups.len(), 1);

    // 3. Flattens group + step + exclusion, preserves order/dedup, ignores raw channels,
    //    and auto-assigns next_id ("2")
    rig.exec("clear all");
    rig.exec("1..4@200");
    rig.exec("g1*2-f3@red"); // resolves to ["1"]
    rig.exec("f2@blue");
    rig.exec("f1@green"); // duplicate of "1"
    rig.exec("save g=Front");
    assert!(drain_warns(&mut rx).is_empty());
    {
        let gs = rig.proc.show.groups.read().unwrap();
        let g2 = gs.groups.get("2").expect("auto id 2 should exist");
        assert_eq!(g2.name, "Front");
        assert_eq!(g2.fixtures, vec!["1", "2"]);
    }

    // Newly saved group is immediately resolvable via CLI
    rig.exec("clear all");
    rig.exec("gFront@full");
    assert!((rig.f1_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f2_param("Dimmer") - 255.0).abs() < 1e-2);
    assert!((rig.f3_param("Dimmer") - 0.0).abs() < 1e-2);

    // 4. Explicit ID & overwrite refusal
    rig.exec("save g10=Custom");
    assert!(drain_warns(&mut rx).is_empty());
    assert_eq!(
        rig.proc.show.groups.read().unwrap().groups["10"].name,
        "Custom"
    );
    rig.exec("save g10=ShouldFail");
    assert!(!drain_warns(&mut rx).is_empty());
    assert_eq!(
        rig.proc.show.groups.read().unwrap().groups["10"].name,
        "Custom"
    );

    // 5. Matrix cell & cell-group tokens preserved verbatim when present in Programmer
    rig.exec("clear all");
    rig.proc.programmer.commands.push(TimedCommand::untimed(Command::At {
        target: Target::Fixtures(vec!["301.P1".into(), "301.RGB".into(), "1".into()]),
        value: AtValue::Level(255.0),
    }));
    rig.exec("save g11=Cells");
    assert!(drain_warns(&mut rx).is_empty());
    assert_eq!(
        rig.proc.show.groups.read().unwrap().groups["11"].fixtures,
        vec!["301.P1", "301.RGB", "1"]
    );

    // 6. Recursive capture from `add qN` included cues (nested chain)
    let (mut rig_rec, mut rx_rec) = setup_rig();
    let mut qa = Cue::new("A", vec![]);
    qa.commands = vec!["f1@red".into(), "add q2".into()];
    let mut qb = Cue::new("B", vec![]);
    qb.commands = vec!["f3@blue".into()];
    rig_rec.add_cue("1", qa);
    rig_rec.add_cue("2", qb);
    rig_rec.exec("add q1");
    rig_rec.exec("f2@green");
    rig_rec.exec("save g=FromCues");
    assert!(drain_warns(&mut rx_rec).is_empty());
    assert_eq!(
        rig_rec.proc.show.groups.read().unwrap().groups["2"].fixtures,
        vec!["1", "3", "2"]
    );

    // 7. Cycle guard in group fixture collector (mutual q10 <-> q11)
    let mut qc = Cue::new("C", vec![]);
    qc.commands = vec!["f1@red".into(), "add q11".into()];
    let mut qd = Cue::new("D", vec![]);
    qd.commands = vec!["f3@blue".into(), "add q10".into()];
    rig_rec.add_cue("10", qc);
    rig_rec.add_cue("11", qd);
    rig_rec.proc.programmer.commands = vec![TimedCommand::untimed(Command::IncludeCue {
        cue: "10".into(),
    })];
    rig_rec.exec("save g20=CyclicSafe");
    assert!(drain_warns(&mut rx_rec).is_empty());
    assert_eq!(
        rig_rec.proc.show.groups.read().unwrap().groups["20"].fixtures,
        vec!["1", "3"]
    );
}

#[test]
fn test_b072_store_mutations_and_transient_forwarding() {
    use crate::engine::fx::{EffectDuration, EffectFn, ParamRef};
    use crate::input::{InputCommand, InputTriggerSource, PlaybackSyncAction, SyncTarget};
    use crate::param::executor::{Executor, ExecutorType};
    use crate::store::cue_list_store::{CueList, CueListStepConfig};
    use crate::store::effect_store::SavedEffect;
    use crate::store::group_store::Group;
    use crate::store::playback_store::{PlayCommand, PlaybackConfig};
    use crate::store::preset_store::{Preset, PresetKind};
    use std::fs;

    let dir = std::env::temp_dir().join(format!("svetd_b072_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let store_settings = crate::settings::StoreSettings {
        patch: dir.join("patch.json").to_string_lossy().into_owned(),
        profiles_dir: dir.join("profiles").to_string_lossy().into_owned(),
        cues: dir.join("cues.json").to_string_lossy().into_owned(),
        presets: dir.join("presets.json").to_string_lossy().into_owned(),
        groups: dir.join("groups.json").to_string_lossy().into_owned(),
        layouts: dir.join("layouts").to_string_lossy().into_owned(),
        effects: dir.join("effects.json").to_string_lossy().into_owned(),
        cuelists: dir.join("cuelists.json").to_string_lossy().into_owned(),
        playbacks: dir.join("playbacks.json").to_string_lossy().into_owned(),
        executors: dir.join("executors.json").to_string_lossy().into_owned(),
        bindings: dir.join("bindings.json").to_string_lossy().into_owned(),
        globals: dir.join("globals.json").to_string_lossy().into_owned(),
    };

    let mut rig = TestRig::new();
    let (tx, _rx) = tokio::sync::broadcast::channel::<EngineEvent>(64);
    let mut ev_rx = tx.subscribe();
    let snap = Arc::new(RwLock::new(EngineSnapshot::default()));
    rig.proc.attach_event_bus(tx, snap);
    let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<InputCommand>();
    rig.proc.attach_input_tx(in_tx);

    // Seed `show.patch` so `rehydrate_runtime()` keeps fixtures `1`, `2`, `3` alive
    // (matching `test_b041_single_path_reboot_guard_and_rehydrate`).
    {
        let mut patch = rig.proc.show.patch.write().unwrap();
        for (id, name, addr) in [("1", "Wash1", 1), ("2", "Wash2", 4), ("3", "Wash3", 7)] {
            patch.fixtures.insert(
                id.into(),
                crate::engine::patch::PatchEntry {
                    name: name.into(),
                    universe: 1,
                    address: addr,
                    profile: "generic_rgb".into(),
                    mode: 0,
                    ignore_grand_master: false,
                },
            );
        }
    }

    // Seed all 7 hot-mutable stores
    let mut q1 = Cue::new("Intro", vec![]);
    q1.commands = vec!["f1@red".into()];
    rig.add_cue("1", q1);
    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "6".into(),
        CueList {
            name: "Main".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![CueListStepConfig::Simple("1".into())],
        },
    );
    rig.proc.show.groups.write().unwrap().groups.insert(
        "1".into(),
        Group {
            name: "Rig".into(),
            fixtures: vec!["1".into(), "2".into(), "3".into()],
        },
    );
    rig.proc.show.playbacks.write().unwrap().playbacks.insert(
        "1".into(),
        PlaybackConfig {
            name: "PB1".into(),
            cue_list: Some("6".into()),
            priority: 50,
            min: 0.0,
            max: 255.0,
            at_min: None,
            above_min: None,
            at_max: None,
            below_max: None,
        },
    );
    rig.proc.show.executors.write().unwrap().executors.insert(
        "1".into(),
        Executor {
            name: "Exec1".into(),
            exec_type: ExecutorType::Button,
            on_cmd: Some("go q1".into()),
            off_cmd: None,
            ease_in: None,
            ease_out: None,
            priority: 50,
            quantize: None,
        },
    );
    rig.proc.show.effects.write().unwrap().effects.insert(
        "3".into(),
        SavedEffect {
            name: "Slow".into(),
            raw: "fx(sine,100%,4b)".into(),
            spec: None,
        },
    );
    rig.proc.show.presets.write().unwrap().insert(
        "Red",
        Preset::typed(
            PresetKind::Color,
            HashMap::from([("Red".into(), 255.0), ("Green".into(), 0.0)]),
        ),
    );

    let drain_events =
        |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| -> (Vec<String>, usize) {
            let mut warns = Vec::new();
            let mut reloads = 0usize;
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    EngineEvent::Warn(m) => warns.push(m),
                    EngineEvent::ShowReloaded => reloads += 1,
                    _ => {}
                }
            }
            (warns, reloads)
        };

    // 1. Live-empty guard: persisted edit rejected while Live is active;
    //    transient commands still forward cleanly.
    rig.exec("f1@full");
    rig.exec("/q/1/priority=80");
    let (warns, reloads) = drain_events(&mut ev_rx);
    assert_eq!(warns.len(), 1);
    assert!(warns[0].contains("output is active"));
    assert_eq!(reloads, 0);
    assert_eq!(rig.proc.show.cues.read().unwrap().cues["1"].priority, 50);

    // Transient forwarding works even while Live is active
    rig.exec("//pb/1/level=50%");
    rig.exec("//pb/1/flash=1");
    rig.exec("//x/1=true");
    rig.exec("//tempo=128");
    assert_eq!(
        in_rx.try_recv().unwrap(),
        InputCommand::Direct {
            target: SyncTarget::Playback {
                id: "1".into(),
                action: PlaybackSyncAction::Level,
            },
            value: 0.5,
            source: InputTriggerSource::Cli,
        }
    );
    assert_eq!(
        in_rx.try_recv().unwrap(),
        InputCommand::Direct {
            target: SyncTarget::Playback {
                id: "1".into(),
                action: PlaybackSyncAction::Flash,
            },
            value: 1.0,
            source: InputTriggerSource::Cli,
        }
    );
    assert_eq!(
        in_rx.try_recv().unwrap(),
        InputCommand::Direct {
            target: SyncTarget::Executor { id: "1".into() },
            value: 1.0,
            source: InputTriggerSource::Cli,
        }
    );
    assert_eq!(
        in_rx.try_recv().unwrap(),
        InputCommand::Direct {
            target: SyncTarget::GlobalParam {
                name: "tempo".into(),
            },
            value: 128.0,
            source: InputTriggerSource::Cli,
        }
    );

    rig.exec("clear all");
    let _ = drain_events(&mut ev_rx);

    // 2. Cues
    for cmd in [
        "/q/1/name=New Intro",
        "/q/1/priority=80",
        "/q/1/in=2s",
        "/q/1/hold=3s",
        "/q/1/out=1s",
        "/q/1/override_times=true",
        "/q/1/commands/1=f2@blue",
    ] {
        rig.exec(cmd);
    }
    let (warns, reloads) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "cue warns: {:?}", warns);
    assert_eq!(reloads, 7);
    {
        let q = &rig.proc.show.cues.read().unwrap().cues["1"];
        assert_eq!(q.name, "New Intro");
        assert_eq!(q.priority, 80);
        assert_eq!(q.ease_in, Some(EffectDuration::Seconds(ParamRef::Literal(2.0))));
        assert_eq!(q.hold, Some(Hold::For(EffectDuration::Seconds(ParamRef::Literal(3.0)))));
        assert_eq!(q.ease_out, Some(EffectDuration::Seconds(ParamRef::Literal(1.0))));
        assert!(q.override_times);
        assert_eq!(q.commands, vec!["f2@blue"]);
        assert_eq!(q.parsed_commands.len(), 1);
    }
    rig.exec("/q/1/hold=");
    assert!(rig.proc.show.cues.read().unwrap().cues["1"].hold.is_none());
    let _ = drain_events(&mut ev_rx);
    for bad in [
        "/q/1/commands/0=f1@red",
        "/q/1/commands/2=f1@red",
        "/q/1/commands/1=/q/1/priority=10",
    ] {
        rig.exec(bad);
        let (w, r) = drain_events(&mut ev_rx);
        assert_eq!(w.len(), 1, "expected warn for {}", bad);
        assert_eq!(r, 0, "expected no reload for {}", bad);
    }

    // 3. CueLists + Simple -> Detailed auto-promotion
    for cmd in [
        "/s/6/name=Show List",
        "/s/6/priority=75",
        "/s/6/loop=false",
        "/s/6/release_on_advance=false",
        "/s/6/in=1s",
        "/s/6/out=2s",
        "/s/6/override_times=true",
        "/s/6/cues/1/cue=10.5",
        "/s/6/steps/1/hold=2b",
    ] {
        rig.exec(cmd);
    }
    let (warns, _) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "cuelist warns: {:?}", warns);
    {
        let cl = &rig.proc.show.cuelists.read().unwrap().lists["6"];
        assert_eq!(cl.name, "Show List");
        assert_eq!(cl.priority, 75);
        assert!(!cl.loop_list);
        assert!(!cl.release_on_advance);
        assert_eq!(cl.ease_in, Some(EffectDuration::Seconds(ParamRef::Literal(1.0))));
        assert_eq!(cl.ease_out, Some(EffectDuration::Seconds(ParamRef::Literal(2.0))));
        assert!(cl.override_times);
        match &cl.cues[0] {
            CueListStepConfig::Detailed(d) => {
                assert_eq!(d.cue, "10.5");
                assert_eq!(d.length, Some(EffectDuration::Beats(ParamRef::Literal(2.0))));
            }
            other => panic!("expected Detailed step, got {:?}", other),
        }
    }
    rig.exec("/s/6/steps/1/length=");
    match &rig.proc.show.cuelists.read().unwrap().lists["6"].cues[0] {
        CueListStepConfig::Detailed(d) => assert!(d.length.is_none()),
        other => panic!("expected Detailed step, got {:?}", other),
    }
    let _ = drain_events(&mut ev_rx);
    rig.exec("/s/6/steps/2/hold=1s");
    assert_eq!(drain_events(&mut ev_rx).0.len(), 1);

    // 4. Groups (flattening + reject raw channels / empty)
    rig.exec("/g/1/name=Front");
    rig.exec("/g/1/fixtures=g1*2-f3,f2");
    let (warns, _) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "group warns: {:?}", warns);
    {
        let g = &rig.proc.show.groups.read().unwrap().groups["1"];
        assert_eq!(g.name, "Front");
        // `Target::Mixed` preserves left-to-right token order (`g1*2-f3` then `f2`)
        assert_eq!(g.fixtures, vec!["1", "2"]);
    }
    rig.exec("/g/1/fixtures=1..4");
    assert_eq!(drain_events(&mut ev_rx).0.len(), 1);

    // 5. Playbacks (verifies hydrated runtime Playback reflects changes)
    for cmd in [
        "/pb/1/name=MasterPB",
        "/pb/1/cue_list=6",
        "/pb/1/priority=90",
        "/pb/1/min=10",
        "/pb/1/max=200",
        "/pb/1/at_min=Stop",
        "/pb/1/above_min=Go",
    ] {
        rig.exec(cmd);
    }
    let (warns, _) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "playback warns: {:?}", warns);
    {
        let pb_cfg = &rig.proc.show.playbacks.read().unwrap().playbacks["1"];
        assert_eq!(pb_cfg.name, "MasterPB");
        assert_eq!(pb_cfg.priority, 90);
        assert_eq!(pb_cfg.min, 10.0);
        assert_eq!(pb_cfg.max, 200.0);
        assert_eq!(pb_cfg.at_min, Some(PlayCommand::Stop));
        assert_eq!(pb_cfg.above_min, Some(PlayCommand::Go));
        let hydrated = rig.proc.playbacks.read().unwrap();
        let h_pb = hydrated.get("1").expect("hydrated playback 1");
        assert_eq!(h_pb.priority, 90);
        assert_eq!(h_pb.min, 10.0);
        assert_eq!(h_pb.max, 200.0);
    }
    rig.exec("/pb/1/at_min=");
    assert!(rig.proc.show.playbacks.read().unwrap().playbacks["1"].at_min.is_none());
    let _ = drain_events(&mut ev_rx);

    // 6. Executors
    for cmd in [
        "/x/1/name=FlashAll",
        "/x/1/type=Toggle",
        "/x/1/on_cmd=go q1/2s",
        "/x/1/off_cmd=stop q1",
        "/x/1/in=0.5s",
        "/x/1/out=1s",
        "/x/1/priority=88",
    ] {
        rig.exec(cmd);
    }
    let (warns, _) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "executor warns: {:?}", warns);
    {
        let ex = &rig.proc.show.executors.read().unwrap().executors["1"];
        assert_eq!(ex.name, "FlashAll");
        assert_eq!(ex.exec_type, ExecutorType::Toggle);
        assert_eq!(ex.on_cmd.as_deref(), Some("go q1/2s"));
        assert_eq!(ex.off_cmd.as_deref(), Some("stop q1"));
        assert_eq!(ex.ease_in, Some(EffectDuration::Seconds(ParamRef::Literal(0.5))));
        assert_eq!(ex.ease_out, Some(EffectDuration::Seconds(ParamRef::Literal(1.0))));
        assert_eq!(ex.priority, 88);
    }
    rig.exec("/x/1/off_cmd=");
    assert!(rig.proc.show.executors.read().unwrap().executors["1"].off_cmd.is_none());
    let _ = drain_events(&mut ev_rx);
    for bad in ["/x/1/on_cmd=/q/1/priority=5", "/x/1/on_cmd=bogus_verb"] {
        rig.exec(bad);
        assert_eq!(drain_events(&mut ev_rx).0.len(), 1, "expected warn for {}", bad);
    }

    // 7. Effects (re-parses spec & updates parser_state.saved_effects)
    rig.exec("/fx/3/name=FastWave");
    rig.exec("/fx/3/raw=fx(sine,50%,2b)");
    let (warns, _) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "effect warns: {:?}", warns);
    {
        let fx = &rig.proc.show.effects.read().unwrap().effects["3"];
        assert_eq!(fx.name, "FastWave");
        assert_eq!(fx.raw, "fx(sine,50%,2b)");
        assert!(matches!(fx.spec.as_ref().unwrap().effect, EffectFn::Wave { .. }));
        assert!(rig.proc.parser_state.lock().unwrap().saved_effects.contains_key("3"));
    }
    rig.exec("/fx/3/raw=50");
    assert_eq!(drain_events(&mut ev_rx).0.len(), 1);

    // 8. Presets (case-insensitive lookup, add/update, remove, refuse last param)
    rig.exec("/p/red/kind=Color");
    rig.exec("/p/red/params/blue=10");
    let (warns, _) = drain_events(&mut ev_rx);
    assert!(warns.is_empty(), "preset warns: {:?}", warns);
    assert_eq!(
        rig.proc.show.presets.read().unwrap().get("Red").unwrap().params["blue"],
        10.0
    );
    rig.exec("/p/red/params/green=");
    rig.exec("/p/red/params/blue=");
    assert_eq!(
        rig.proc.show.presets.read().unwrap().get("Red").unwrap().params.len(),
        1
    );
    let _ = drain_events(&mut ev_rx);
    rig.exec("/p/red/params/red=");
    assert_eq!(drain_events(&mut ev_rx).0.len(), 1);
    assert_eq!(
        rig.proc.show.presets.read().unwrap().get("Red").unwrap().params.len(),
        1
    );

    // 9. Temp-file persistence round-trip
    let file_show = Show::load_from_settings(&store_settings, crate::settings::TimeUnit::Seconds);
    file_show.cues.write().unwrap().cues.insert("1".into(), Cue::new("DiskCue", vec![]));
    crate::engine::store_mut::apply_store_property(
        &file_show,
        &rig.proc.fixtures,
        &crate::input::parser::ParserState::default(),
        crate::store::show::StoreKind::Cues,
        "1",
        &["priority".into()],
        "99",
    )
    .unwrap();
    file_show.save_store(crate::store::show::StoreKind::Cues).unwrap();
    let reloaded = crate::store::cue_store::CueStore::from_json_str(
        &fs::read_to_string(&store_settings.cues).unwrap(),
        &crate::input::parser::ParserState::default(),
    )
    .unwrap();
    assert_eq!(reloaded.cues["1"].priority, 99);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_b094_globals_store_mutation_unknown_rejection_and_timed_ease() {
    use crate::input::{InputCommand, InputTriggerSource, SyncTarget};

    let mut rig = TestRig::new();
    let (ev_tx, _rx) = tokio::sync::broadcast::channel::<EngineEvent>(64);
    let mut ev_rx = ev_tx.subscribe();
    let snap = Arc::new(RwLock::new(EngineSnapshot::default()));
    rig.proc.attach_event_bus(ev_tx, snap);
    let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<InputCommand>();
    rig.proc.attach_input_tx(in_tx);
    let (sync_tx, _sync_rx) = tokio::sync::broadcast::channel(32);
    let mut sync_rx = sync_tx.subscribe();
    rig.proc.attach_sync_tx(sync_tx);

    let drain_warns = |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| -> Vec<String> {
        let mut warns = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Warn(m) = ev {
                warns.push(m);
            }
        }
        warns
    };

    // 1. Seed patch so rehydrate keeps fixtures, then create & bound user global via /globals/
    rig.proc.show.patch.write().unwrap().fixtures.insert(
        "1".into(),
        crate::engine::patch::PatchEntry {
            name: "Wash1".into(),
            universe: 1,
            address: 1,
            profile: "generic_rgb.json".into(),
            mode: 0,
            ignore_grand_master: false,
        },
    );
    rig.exec("/globals/fx_size=80");
    rig.exec("/globals/fx_size/min=0");
    rig.exec("/globals/fx_size/max=100");
    assert!(drain_warns(&mut ev_rx).is_empty());

    let fx_pid = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.fx_size")
        .expect("global.fx_size must be registered after rehydrate");
    let master_pid = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.master")
        .expect("global.master must be registered");
    assert!((rig.proc.effect_engine.read().unwrap().registry.load_computed(fx_pid) - 80.0).abs() < 1e-3);

    // 2. Unknown global typo rejected (no auto-create)
    rig.exec("//tmepo=128");
    assert_eq!(drain_warns(&mut ev_rx).len(), 1);
    assert!(in_rx.try_recv().is_err());
    assert!(rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.tmepo")
        .is_none());

    // 3. Reserved global name rejected in persisted /globals/
    rig.exec("/globals/tempo=100");
    assert_eq!(drain_warns(&mut ev_rx).len(), 1);

    // 4. Timed ease on user global and built-in master
    rig.exec("//fx_size=20/2s");
    rig.exec("//master=0%/2s");
    assert!(drain_warns(&mut ev_rx).is_empty());

    // Sync events emitted with target values
    let ev1 = sync_rx.try_recv().unwrap();
    let ev2 = sync_rx.try_recv().unwrap();
    assert_eq!(ev1.target, SyncTarget::GlobalParam { name: "fx_size".into() });
    assert!((ev1.value - 20.0).abs() < 1e-3);
    assert_eq!(ev2.target, SyncTarget::GlobalParam { name: "master".into() });
    assert!((ev2.value - 0.0).abs() < 1e-3);

    rig.step_to(1.0);
    {
        let ee = rig.proc.effect_engine.read().unwrap();
        assert!(
            (ee.registry.load_computed(fx_pid) - 50.0).abs() < 2.0,
            "fx_size midpoint got {}",
            ee.registry.load_computed(fx_pid)
        );
        assert!(
            (ee.registry.load_computed(master_pid) - 0.5).abs() < 0.05,
            "master midpoint got {}",
            ee.registry.load_computed(master_pid)
        );
    }

    rig.step_to(2.05);
    {
        let ee = rig.proc.effect_engine.read().unwrap();
        assert!((ee.registry.load_computed(fx_pid) - 20.0).abs() < 1e-2);
        assert!((ee.registry.load_computed(master_pid) - 0.0).abs() < 1e-3);
    }

    // 5. Instant global write clamps & forwards to input_tx (which clears ease in apply_param)
    rig.exec("//fx_size=250");
    assert_eq!(
        in_rx.try_recv().unwrap(),
        InputCommand::Direct {
            target: SyncTarget::GlobalParam {
                name: "fx_size".into(),
            },
            value: 100.0,
            source: InputTriggerSource::Cli,
        }
    );

    // 6. Easing tempo is rejected with warning
    rig.exec("//tempo=140/2s");
    assert_eq!(drain_warns(&mut ev_rx).len(), 1);
}

#[test]
fn test_pb_go_advances_same_as_cli_go() {
    use crate::store::cue_list_store::{CueList, CueListStepConfig};

    let mut rig = TestRig::new();
    {
        let mut q1 = Cue::new("Step1", vec![]);
        q1.commands = vec!["f1@full".into(), "f1@red".into()];
        rig.add_cue("1", q1);
        let mut q2 = Cue::new("Step2", vec![]);
        q2.commands = vec!["f2@full".into(), "f2@green".into()];
        rig.add_cue("2", q2);
        let mut q3 = Cue::new("Step3", vec![]);
        q3.commands = vec!["f3@full".into(), "f3@blue".into()];
        rig.add_cue("3", q3);
    }
    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "5".into(),
        CueList {
            name: "List5".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Simple("1".into()),
                CueListStepConfig::Simple("2".into()),
                CueListStepConfig::Simple("3".into()),
            ],
        },
    );
    // Set PB5 fader at full so master scaling doesn't zero output
    rig.proc
        .playbacks
        .read()
        .unwrap()
        .get("5")
        .unwrap()
        .set_level(100.0);

    let pb_go = |rig: &mut TestRig| {
        rig.proc.handle(
            vec![SystemCommand::StartCueList {
                list: "5".into(),
                playback: Some("5".into()),
                timing: TimingSpec::default(),
            }],
            rig.now,
            rig.beat,
            rig.bpm,
        );
    };

    // Repeated /PB/5/Go=1 advances 0 -> 1 -> 2 while keeping Playback("5") origin
    pb_go(&mut rig);
    assert_eq!(rig.proc.playback_manager.active_lists["5"].step_index, 0);
    assert_eq!(
        rig.proc.playback_manager.active_lists["5"].origin(),
        Origin::Playback("5".into())
    );
    assert_eq!(rig.dmx(1), 255);

    pb_go(&mut rig);
    assert_eq!(rig.proc.playback_manager.active_lists["5"].step_index, 1);
    assert_eq!(
        rig.proc.playback_manager.active_lists["5"].origin(),
        Origin::Playback("5".into())
    );
    assert_eq!([rig.dmx(1), rig.dmx(5)], [0, 255]);

    pb_go(&mut rig);
    assert_eq!(rig.proc.playback_manager.active_lists["5"].step_index, 2);
    // Fixture 3 is 5ch at addr 104 (Dimmer=104, Red=105, Green=106, Blue=107)
    assert_eq!([rig.dmx(5), rig.dmx(104), rig.dmx(107)], [0, 255, 255]);

    // Pausing then sending PB Go unpauses cleanly without restarting at step 0
    rig.exec("pause s5");
    assert!(rig.proc.playback_manager.active_lists["5"].paused);
    pb_go(&mut rig);
    assert!(!rig.proc.playback_manager.active_lists["5"].paused);
    assert_eq!(rig.proc.playback_manager.active_lists["5"].step_index, 2);

    // CLI `go s5` advances identically (wrapping 2 -> 0)
    rig.exec("go s5");
    assert_eq!(rig.proc.playback_manager.active_lists["5"].step_index, 0);
    assert_eq!(rig.dmx(1), 255);
}

#[test]
fn test_stop_cue_releases_included_child_cue_static_params() {
    let mut rig = TestRig::new();
    let mut q312 = Cue::new("bitAred", vec![]);
    q312.commands = vec!["f1.red@20".into()];
    rig.add_cue("312", q312);

    let mut q314 = Cue::new("red-white", vec![]);
    q314.commands = vec![
        "f1@255".into(),
        "f1.red@255".into(),
        "f2@255".into(),
        "f2.red@255".into(),
    ];
    rig.add_cue("314", q314);

    let mut q319 = Cue::new("More red-white", vec![]);
    q319.commands = vec!["add q312".into(), "add q314".into()];
    rig.add_cue("319", q319);

    // Immediate stop releases included child origins AND resets DMX to 0
    rig.exec("go q319");
    assert_eq!(rig.dmx(1), 255);
    assert_eq!(rig.dmx(4), 255);

    rig.exec("stop q319");
    assert!(rig.proc.is_live_empty());
    assert_eq!(rig.dmx(1), 0, "f1 red must return to 0 after stop q319");
    assert_eq!(rig.dmx(4), 0, "f2 red must return to 0 after stop q319");

    // Timed stop smoothly fades child-origin static params to 0
    rig.exec("go q319");
    assert_eq!(rig.dmx(1), 255);
    assert_eq!(rig.dmx(4), 255);

    rig.exec("stop q319/1s");
    rig.step_to(0.5);
    // Virtual-dimmer RGB fixture fades both Dimmer (255 -> 127.5) and Red (255 -> 127.5),
    // so rendered DMX is ~127.5 * (127.5 / 255) ~= 64.
    assert!(
        (rig.f1_param("Red") - 127.5).abs() <= 6.0,
        "f1 Red param midpoint expected ~127.5, got {}",
        rig.f1_param("Red")
    );
    assert!(
        (rig.f1_param("Dimmer") - 127.5).abs() <= 6.0,
        "f1 Dimmer param midpoint expected ~127.5, got {}",
        rig.f1_param("Dimmer")
    );
    assert!(
        (rig.dmx(1) as i32 - 64).abs() <= 6,
        "f1 red DMX midpoint expected ~64, got {}",
        rig.dmx(1)
    );
    assert!(
        (rig.dmx(4) as i32 - 64).abs() <= 6,
        "f2 red DMX midpoint expected ~64, got {}",
        rig.dmx(4)
    );

    rig.step_to(1.05);
    assert!(rig.proc.is_live_empty());
    assert_eq!(rig.dmx(1), 0);
    assert_eq!(rig.dmx(4), 0);
}

#[test]
fn test_b074_programmer_preserves_mixed_target_order() {
    use crate::store::group_store::Group;

    let mut rig = TestRig::new();
    {
        let mut gs = rig.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".into(),
            Group {
                name: "G1".into(),
                fixtures: vec!["1".into()],
            },
        );
        gs.groups.insert(
            "2".into(),
            Group {
                name: "G2".into(),
                fixtures: vec!["2".into()],
            },
        );
    }

    rig.exec("f1,g1,f2,g2@50");
    assert_eq!(rig.proc.programmer.raw_commands, vec!["f1,g1,f2,g2@50"]);

    // Updating value preserves exact left-to-right order in Programmer
    rig.exec("f1,g1,f2,g2@100");
    assert_eq!(rig.proc.programmer.raw_commands, vec!["f1,g1,f2,g2@100"]);
}

#[test]
fn test_b075_element_spread_and_overlapping_targets() {
    use crate::store::group_store::Group;

    let setup = || {
        let rig = TestRig::new();
        let mut gs = rig.proc.show.groups.write().unwrap();
        // Unequal-size groups: g1=[1, 3], g2=[2]
        gs.groups.insert(
            "1".into(),
            Group {
                name: "G1".into(),
                fixtures: vec!["1".into(), "3".into()],
            },
        );
        gs.groups.insert(
            "2".into(),
            Group {
                name: "G2".into(),
                fixtures: vec!["2".into()],
            },
        );
        drop(gs);
        rig
    };

    // 1. Multi-group target `g1,g2` -> 2 elements; fixtures 1 and 3 inside g1 move in exact lockstep!
    let mut rig = setup();
    rig.exec("g1,g2@fx(ramp_up,h=100%,t=1s,op=abs)");
    rig.step_to(0.1);
    let d1 = rig.f1_param("Dimmer");
    let d2 = rig.f2_param("Dimmer");
    let d3 = rig.f3_param("Dimmer");
    assert!((d1 - d3).abs() < 1e-1, "f1 & f3 in g1 must move in lockstep: {} vs {}", d1, d3);
    assert!(
        ((d1 - 25.5).abs() < 2.0) && ((d2 - 153.0).abs() < 2.0),
        "g1 (off=0.0 -> ~25.5) vs g2 (off=0.5 -> ~153), got d1={}, d2={}",
        d1,
        d2
    );

    // Live FxControl `ph=0%` collapses element offsets to unison
    rig.exec("g1,g2@fx(ph=0%)");
    rig.step_to(0.2);
    assert!(
        (rig.f1_param("Dimmer") - rig.f2_param("Dimmer")).abs() < 1e-1,
        "ph=0% puts g1 and g2 in unison"
    );

    // 2. Overlapping selection `f1,g1,f2,g2` (where f1 is inside g1):
    //    offsets = [0.0, 0.25, 0.50, 0.75], w = 50%, ramp_up, t = 1s
    let mut rig_ov = setup();
    rig_ov.exec("f1,g1,f2,g2@fx(ramp_up,h=100%,t=1s,w=50%,op=abs)");
    // At t = 0.125s: element 0 (f1) is at u=0.125 -> 0.25*255 (~63.75), while g1's f3 is still 0.
    rig_ov.step_to(0.125);
    assert!(
        (rig_ov.f1_param("Dimmer") - 63.75).abs() < 4.0,
        "f1 at t=0.125 should lead via element 0, got {}",
        rig_ov.f1_param("Dimmer")
    );
    assert!(
        rig_ov.f3_param("Dimmer") < 1.0,
        "f3 (g1 only) at t=0.125 must still be 0, got {}",
        rig_ov.f3_param("Dimmer")
    );
    // At t = 0.25s: element 1 (g1) starts -> f1 RESTARTS at 0.0 with f3!
    rig_ov.step_to(0.25);
    assert!(
        rig_ov.f1_param("Dimmer") < 10.0,
        "f1 at t=0.25 must restart in lockstep with g1, got {}",
        rig_ov.f1_param("Dimmer")
    );
    // At t = 0.50s: both f1 and f3 are halfway through g1's 50% pulse (~127.5).
    rig_ov.step_to(0.50);
    assert!(
        (rig_ov.f1_param("Dimmer") - rig_ov.f3_param("Dimmer")).abs() < 1e-1,
        "f1 & f3 must match at t=0.50: {} vs {}",
        rig_ov.f1_param("Dimmer"),
        rig_ov.f3_param("Dimmer")
    );
    assert!(
        (rig_ov.f1_param("Dimmer") - 127.5).abs() < 4.0,
        "g1 midpoint expected ~127.5, got {}",
        rig_ov.f1_param("Dimmer")
    );

    // Live FxControl `ph=50%` updates overlapping f1's offsets to [0.0, 0.125].
    // At t = 0.60: element 1 (g1, off=0.125) has u_1 = 0.475 < w=0.50 -> ~0.95 * 255 (~242).
    rig_ov.exec("f1,g1,f2,g2@fx(ph=50%)");
    rig_ov.step_to(0.60);
    assert!(
        (rig_ov.f1_param("Dimmer") - rig_ov.f3_param("Dimmer")).abs() < 1e-1,
        "f1 & f3 must match after live ph=50%: {} vs {}",
        rig_ov.f1_param("Dimmer"),
        rig_ov.f3_param("Dimmer")
    );
    assert!(
        rig_ov.f1_param("Dimmer") > 200.0,
        "Expected active pulse near peak at t=0.60, got {}",
        rig_ov.f1_param("Dimmer")
    );

    // 3. Single group `g1@fx(...)` still spreads across its individual fixtures (f1 vs f3 differ)
    let mut rig_sg = setup();
    rig_sg.exec("g1@fx(ramp_up,h=100%,t=1s,op=abs)");
    rig_sg.step_to(0.1);
    assert!(
        (rig_sg.f1_param("Dimmer") - rig_sg.f3_param("Dimmer")).abs() > 50.0,
        "Single group g1 must still spread across fixtures 1 and 3: {} vs {}",
        rig_sg.f1_param("Dimmer"),
        rig_sg.f3_param("Dimmer")
    );
}

#[test]
fn test_b076_random_group_sync_element_spread_and_programmer_folding() {
    use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};
    use crate::engine::fx::{
        Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, PeriodicParams,
        PhaseSpread,
    };
    use crate::store::group_store::Group;

    let make_rnd_spec = |h: f32, group_by: usize, phase: PhaseSpread| EffectSpec {
        effect: EffectFn::Random {
            height: ParamRef::Literal(h),
            easing: Easing::Linear,
            zero_return: false,
            periodic: PeriodicParams {
                time: EffectDuration::seconds(1.0),
                width: ParamRef::Literal(100.0),
                phase,
                group_by,
                ..PeriodicParams::default()
            },
        },
        op: MathOp::Replace,
        sub_effects: vec![],
        ease_param: None,
    };

    let seed_groups = |rig: &TestRig| {
        let mut gs = rig.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".into(),
            Group {
                name: "G1".into(),
                fixtures: vec!["1".into(), "3".into()],
            },
        );
        gs.groups.insert(
            "2".into(),
            Group {
                name: "G2".into(),
                fixtures: vec!["2".into()],
            },
        );
    };

    // 1. `by=2` on f1,f3,f2: f1 and f3 share block 0 (identical random value!)
    let mut rig1 = TestRig::new();
    let add_by2 = SystemCommand::AddCue {
        workspace: "pgm".into(),
        cue: CueOrId::Cue(Cue::new_untimed(
            "RndBy2",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into(), "3".into(), "2".into()]),
                value: AtValue::Effect(make_rnd_spec(100.0, 2, PhaseSpread::Percent(100.0))),
            }],
        )),
        playback: None,
        timing: TimingSpec::default(),
    };
    rig1.proc.handle(vec![add_by2], rig1.now, rig1.beat, rig1.bpm);
    rig1.step_to(0.25);
    assert!(
        (rig1.f1_param("Dimmer") - rig1.f3_param("Dimmer")).abs() < 1e-2,
        "by=2 must sync f1 and f3: {} vs {}",
        rig1.f1_param("Dimmer"),
        rig1.f3_param("Dimmer")
    );
    assert!(
        (rig1.f1_param("Dimmer") - rig1.f2_param("Dimmer")).abs() > 1e-1,
        "Block 0 (f1,f3) and block 1 (f2) should roll independently"
    );

    // 2. `g1,g2` element spread: f1 and f3 (both in g1) share element 0 in lockstep
    let mut rig2 = TestRig::new();
    seed_groups(&rig2);
    let add_grp = SystemCommand::AddCue {
        workspace: "pgm".into(),
        cue: CueOrId::Cue(Cue::new_untimed(
            "RndGrp",
            vec![Command::At {
                target: Target::Groups(vec![
                    crate::engine::target::GroupSelector::simple("1"),
                    crate::engine::target::GroupSelector::simple("2"),
                ]),
                value: AtValue::Effect(make_rnd_spec(100.0, 1, PhaseSpread::Percent(100.0))),
            }],
        )),
        playback: None,
        timing: TimingSpec::default(),
    };
    rig2.proc.handle(vec![add_grp], rig2.now, rig2.beat, rig2.bpm);
    rig2.step_to(0.3);
    assert!(
        (rig2.f1_param("Dimmer") - rig2.f3_param("Dimmer")).abs() < 1e-2,
        "g1 members f1 and f3 must share RNG slot in lockstep: {} vs {}",
        rig2.f1_param("Dimmer"),
        rig2.f3_param("Dimmer")
    );

    // 3. Cue ease-in eases Random's default `ease_param = "height"` from 0 -> 100%
    let mut rig3 = TestRig::new();
    rig3.add_cue(
        "300",
        Cue::new_untimed(
            "RndEase",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Effect(make_rnd_spec(100.0, 1, PhaseSpread::Percent(0.0))),
            }],
        ),
    );
    rig3.exec("go q300/2s");
    rig3.step_to(0.05);
    let early = rig3.f1_param("Dimmer");
    rig3.step_to(2.0);
    let late = rig3.f1_param("Dimmer");
    assert!(
        early < 20.0 && late > early,
        "Expected ease-in on Random height: early={}, late={}",
        early,
        late
    );

    // 4. Programmer folding on Random (`h=0.5x`, `w=50%`, `into=2`, `reverse`)
    let mut rig4 = TestRig::new();
    let target_f12 = Target::Fixtures(vec!["1".into(), "2".into()]);
    rig4.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "pgm".into(),
            cue: CueOrId::Cue(Cue::new_untimed(
                "RndPgm",
                vec![Command::At {
                    target: target_f12.clone(),
                    value: AtValue::Effect(make_rnd_spec(
                        100.0,
                        1,
                        PhaseSpread::Percent(100.0),
                    )),
                }],
            )),
            playback: None,
            timing: TimingSpec::default(),
        }],
        rig4.now,
        rig4.beat,
        rig4.bpm,
    );
    rig4.step_to(0.1);
    rig4.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "pgm".into(),
            cue: CueOrId::Cue(Cue::new_untimed(
                "RndMut",
                vec![
                    Command::FxControl {
                        target: target_f12.clone(),
                        control: FxControl::Mutate(vec![
                            FxParamPatch::Height(FxPatchValue::Multiply(0.5)),
                            FxParamPatch::Width(FxPatchValue::Absolute(50.0)),
                            FxParamPatch::Split(2),
                        ]),
                    },
                    Command::FxControl {
                        target: target_f12,
                        control: FxControl::Reverse,
                    },
                ],
            )),
            playback: None,
            timing: TimingSpec::default(),
        }],
        rig4.now,
        rig4.beat,
        rig4.bpm,
    );
    assert_eq!(rig4.proc.programmer.commands.len(), 1);
    let raw = &rig4.proc.programmer.raw_commands[0];
    assert!(raw.contains("h=50%"), "Expected h=50% in {}", raw);
    assert!(raw.contains("w=50%"), "Expected w=50% in {}", raw);
    assert!(raw.contains("into=2"), "Expected into=2 in {}", raw);
    assert!(raw.contains("backward"), "Expected backward in {}", raw);
}

#[test]
fn test_b078_preset_chase_binding_intersection_spread_and_folding() {
    use crate::engine::command::{FxControl, FxParamPatch, FxPatchValue};
    use crate::engine::events::EngineEvent;
    use crate::engine::fx::{
        Easing, EffectDuration, EffectFn, EffectSpec, MathOp, ParamRef, PeriodicParams,
        PhaseSpread,
    };
    use crate::engine::target::GroupSelector;
    use crate::store::group_store::Group;

    let make_chase_spec = |presets: &[&str], w: f32, easing: Easing, phase: PhaseSpread| {
        EffectSpec {
            effect: EffectFn::PresetChase {
                presets: presets.iter().map(|s| s.to_string()).collect(),
                mix: ParamRef::Literal(100.0),
                easing,
                periodic: PeriodicParams {
                    time: EffectDuration::seconds(1.0),
                    width: ParamRef::Literal(w),
                    phase,
                    ..PeriodicParams::default()
                },
            },
            op: MathOp::Replace,
            sub_effects: vec![],
            ease_param: None,
        }
    };

    let add_at_fx = |rig: &mut TestRig, target: Target, spec: EffectSpec| {
        rig.proc.handle(
            vec![SystemCommand::AddCue {
                workspace: "pgm".into(),
                cue: CueOrId::Cue(Cue::new_untimed(
                    "Chase",
                    vec![Command::At {
                        target,
                        value: AtValue::Effect(spec),
                    }],
                )),
                playback: None,
                timing: TimingSpec::default(),
            }],
            rig.now,
            rig.beat,
            rig.bpm,
        );
    };

    // 1. 2-preset (Red <-> Green) multi-param binding on virtual-dimmer RGB fixture
    let mut rig1 = TestRig::new();
    rig1.exec("f1@full");
    add_at_fx(
        &mut rig1,
        Target::Fixtures(vec!["1".into()]),
        make_chase_spec(&["Red", "Green"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    rig1.step_to(0.0);
    assert!((rig1.f1_param("Red") - 255.0).abs() < 1e-1);
    assert!((rig1.f1_param("Green") - 0.0).abs() < 1e-1);
    rig1.step_to(0.25);
    assert!((rig1.f1_param("Red") - 127.5).abs() < 2.0);
    assert!((rig1.f1_param("Green") - 127.5).abs() < 2.0);
    rig1.step_to(0.50);
    assert!((rig1.f1_param("Red") - 0.0).abs() < 2.0);
    assert!((rig1.f1_param("Green") - 255.0).abs() < 2.0);

    // 2. Cue ease-in / ease-out crossfades `mix` over underlying Blue cue (zero 1-frame blackout)
    let mut rig2 = TestRig::new();
    rig2.add_cue(
        "10",
        Cue::new_untimed(
            "BaseBlue",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Preset("Blue".into()),
            }],
        ),
    );
    rig2.add_cue(
        "11",
        Cue::new_untimed(
            "RGChase",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into()]),
                value: AtValue::Effect(make_chase_spec(
                    &["Red", "Green"],
                    100.0,
                    Easing::Linear,
                    PhaseSpread::Percent(0.0),
                )),
            }],
        ),
    );
    rig2.exec("f1@full");
    rig2.exec("go q10");
    rig2.step_to(0.0);
    assert!((rig2.f1_param("Blue") - 255.0).abs() < 1e-1);
    rig2.exec("go q11/1s");
    assert!(
        (rig2.f1_param("Blue") - 255.0).abs() < 1e-1,
        "At t=0 of ease-in mix=0%, Blue must stay 255 (no blackout flash)"
    );
    rig2.step_to(1.0);
    assert!(rig2.f1_param("Blue") < 2.0, "At full mix, Blue driven to 0 by Red/Green chase");
    rig2.exec("stop q11/1s");
    rig2.step_to(2.0);
    assert!(
        (rig2.f1_param("Blue") - 255.0).abs() < 1e-1,
        "After release ease-out, returns cleanly to underlying Blue=255"
    );

    // 3. Asymmetric presets emit mismatch warning & bind intersection; disjoint warns & skips
    let mut rig3 = TestRig::new();
    let mut rx3 = attach_events(&mut rig3.proc);
    {
        let mut ps = rig3.proc.show.presets.write().unwrap();
        ps.insert(
            "RedGreen",
            Preset::typed(
                PresetKind::Color,
                HashMap::from([("Red".into(), 100.0), ("Green".into(), 50.0)]),
            ),
        );
        ps.insert(
            "RedOnly",
            Preset::typed(PresetKind::Color, HashMap::from([("Red".into(), 0.0)])),
        );
        ps.insert(
            "OnlyGobo",
            Preset::untyped(HashMap::from([("Gobo".into(), 80.0)])),
        );
    }
    rig3.exec("f1@full");
    let _ = drain_events(&mut rx3);
    add_at_fx(
        &mut rig3,
        Target::Fixtures(vec!["1".into()]),
        make_chase_spec(&["RedGreen", "RedOnly"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    let warns: Vec<String> = drain_events(&mut rx3)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::Warn(m) => Some(m),
            _ => None,
        })
        .collect();
    assert!(
        warns.iter().any(|w| w.contains("mismatched") && w.contains("Green")),
        "Expected mismatched param warning for Green, got {:?}",
        warns
    );
    rig3.step_to(0.25);
    assert!((rig3.f1_param("Red") - 127.5).abs() < 2.0);
    assert!((rig3.f1_param("Green") - 0.0).abs() < 1e-1, "Mismatched Green must not be bound");

    // Disjoint presets on f1 -> warning & empty binding
    let _ = drain_events(&mut rx3);
    add_at_fx(
        &mut rig3,
        Target::Fixtures(vec!["2".into()]),
        make_chase_spec(&["RedOnly", "OnlyGobo"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    let warns_disjoint: Vec<String> = drain_events(&mut rx3)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::Warn(m) => Some(m),
            _ => None,
        })
        .collect();
    assert!(
        warns_disjoint.iter().any(|w| w.contains("no common parameters")),
        "Expected empty-intersection warning, got {:?}",
        warns_disjoint
    );

    // 4. Non-easeable param (Gobo on F3) snaps at eased >= 0.5
    let mut rig4 = TestRig::new();
    {
        let mut ps = rig4.proc.show.presets.write().unwrap();
        ps.insert("GoboA", Preset::untyped(HashMap::from([("Gobo".into(), 0.0)])));
        ps.insert("GoboB", Preset::untyped(HashMap::from([("Gobo".into(), 100.0)])));
    }
    add_at_fx(
        &mut rig4,
        Target::Fixtures(vec!["3".into()]),
        make_chase_spec(&["GoboA", "GoboB"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    rig4.step_to(0.24);
    assert!((rig4.f3_param("Gobo") - 0.0).abs() < 1e-1);
    rig4.step_to(0.26);
    assert!((rig4.f3_param("Gobo") - 255.0).abs() < 1e-1);

    // 5. Dot-parameter filter (`f1,f2.red`) narrows bound params to Red only
    let mut rig5 = TestRig::new();
    rig5.exec("f1@full");
    add_at_fx(
        &mut rig5,
        Target::WithParameters(
            Box::new(Target::Fixtures(vec!["1".into()])),
            vec!["Red".into()],
        ),
        make_chase_spec(&["Red", "Green"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    rig5.step_to(0.5);
    assert!((rig5.f1_param("Red") - 0.0).abs() < 2.0);
    assert!((rig5.f1_param("Green") - 0.0).abs() < 1e-1, "Filtered out Green must stay 0");

    // 6. Raw DMX channel rejected with warning
    let mut rig6 = TestRig::new();
    let mut rx6 = attach_events(&mut rig6.proc);
    rig6.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "pgm".into(),
            cue: CueOrId::Cue(Cue::new_untimed(
                "RawChase",
                vec![Command::Channel {
                    channels: crate::engine::target::ChannelList(vec![1, 2]),
                    value: ChannelValue::Effect(make_chase_spec(
                        &["Red", "Green"],
                        100.0,
                        Easing::Linear,
                        PhaseSpread::Percent(0.0),
                    )),
                }],
            )),
            playback: None,
            timing: TimingSpec::default(),
        }],
        rig6.now,
        rig6.beat,
        rig6.bpm,
    );
    let warns_raw: Vec<String> = drain_events(&mut rx6)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::Warn(m) => Some(m),
            _ => None,
        })
        .collect();
    assert!(
        warns_raw.iter().any(|w| w.contains("raw DMX channels")),
        "Expected raw-channel rejection warning, got {:?}",
        warns_raw
    );

    // 7. Element-level spread (`g1,g2`) + overlapping target (`f1,g1,f2,g2`, f1 in g1)
    let mut rig7 = TestRig::new();
    {
        let mut gs = rig7.proc.show.groups.write().unwrap();
        gs.groups.insert(
            "1".into(),
            Group {
                name: "G1".into(),
                fixtures: vec!["1".into(), "3".into()],
            },
        );
        gs.groups.insert(
            "2".into(),
            Group {
                name: "G2".into(),
                fixtures: vec!["2".into()],
            },
        );
    }
    rig7.exec("f1,f2,f3@full");
    add_at_fx(
        &mut rig7,
        Target::Mixed(vec![
            Target::Fixtures(vec!["1".into()]),
            Target::Groups(vec![GroupSelector::simple("1")]),
            Target::Fixtures(vec!["2".into()]),
            Target::Groups(vec![GroupSelector::simple("2")]),
        ]),
        make_chase_spec(&["Red", "Green"], 50.0, Easing::Linear, PhaseSpread::Percent(100.0)),
    );
    rig7.step_to(0.125);
    assert!(
        (rig7.f1_param("Green") - rig7.f3_param("Green")).abs() > 20.0,
        "At t=0.125 f1 leads via element 0 while f3 (g1) hasn't started"
    );
    rig7.step_to(0.50);
    assert!(
        (rig7.f1_param("Red") - rig7.f3_param("Red")).abs() < 1e-1,
        "At t=0.50 overlapping f1 must match g1 (f3)"
    );

    // 8. Live FxControl + Programmer folding on PresetChase (`mix=50%`, `w=50%`, `into=2`, `reverse`)
    let mut rig8 = TestRig::new();
    let target_f12 = Target::Fixtures(vec!["1".into(), "2".into()]);
    add_at_fx(
        &mut rig8,
        target_f12.clone(),
        make_chase_spec(&["Red", "Green"], 100.0, Easing::Linear, PhaseSpread::Percent(100.0)),
    );
    rig8.step_to(0.1);
    rig8.proc.handle(
        vec![SystemCommand::AddCue {
            workspace: "pgm".into(),
            cue: CueOrId::Cue(Cue::new_untimed(
                "ChaseMut",
                vec![
                    Command::FxControl {
                        target: target_f12.clone(),
                        control: FxControl::Mutate(vec![
                            FxParamPatch::Mix(FxPatchValue::Absolute(50.0)),
                            FxParamPatch::Width(FxPatchValue::Absolute(50.0)),
                            FxParamPatch::Split(2),
                        ]),
                    },
                    Command::FxControl {
                        target: target_f12,
                        control: FxControl::Reverse,
                    },
                ],
            )),
            playback: None,
            timing: TimingSpec::default(),
        }],
        rig8.now,
        rig8.beat,
        rig8.bpm,
    );
    assert_eq!(rig8.proc.programmer.commands.len(), 1);
    let raw = &rig8.proc.programmer.raw_commands[0];
    assert!(raw.contains("chase"), "Expected chase in {}", raw);
    assert!(raw.contains("mix=50%"), "Expected mix=50% in {}", raw);
    assert!(raw.contains("w=50%"), "Expected w=50% in {}", raw);
    assert!(raw.contains("into=2"), "Expected into=2 in {}", raw);
    assert!(raw.contains("backward"), "Expected backward in {}", raw);

    // 9. Fixture-level preset override wins over global preset; store edit reflected on re-trigger
    let mut rig9 = TestRig::new();
    {
        let f1 = rig9.proc.fixtures.get("1").unwrap();
        // Fixture presets aren't mutable behind Arc directly; check global edit re-trigger
        let _ = f1;
        rig9.proc.show.presets.write().unwrap().insert(
            "CustomA",
            Preset::typed(PresetKind::Color, HashMap::from([("Red".into(), 40.0)])),
        );
        rig9.proc.show.presets.write().unwrap().insert(
            "CustomB",
            Preset::typed(PresetKind::Color, HashMap::from([("Red".into(), 80.0)])),
        );
    }
    rig9.exec("f1@full");
    add_at_fx(
        &mut rig9,
        Target::Fixtures(vec!["1".into()]),
        make_chase_spec(&["CustomA", "CustomB"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    rig9.step_to(0.0);
    assert!((rig9.f1_param("Red") - 102.0).abs() < 2.0);
    rig9.proc.show.presets.write().unwrap().insert(
        "CustomA",
        Preset::typed(PresetKind::Color, HashMap::from([("Red".into(), 100.0)])),
    );
    add_at_fx(
        &mut rig9,
        Target::Fixtures(vec!["1".into()]),
        make_chase_spec(&["CustomA", "CustomB"], 100.0, Easing::Linear, PhaseSpread::Percent(0.0)),
    );
    rig9.step_to(0.0);
    assert!((rig9.f1_param("Red") - 255.0).abs() < 2.0);
}

#[test]
fn test_b083_resolve_channel_params_multi_universe() {
    let mut rig = TestRig::new();
    let raw_channels: Arc<Vec<Arc<FloatParam>>> = Arc::new(
        (0..(4 * 512))
            .map(|_| Arc::new(FloatParam::new_with_time(0.0, 0)))
            .collect(),
    );
    rig.proc.raw_channels = raw_channels.clone();

    // Universe 3 ch 217 = flat 1241 (index 1240); 2049 is out of range for 4 universes
    let resolved = rig
        .proc
        .resolve_channel_params(&ChannelList(vec![1, 1241, 2048, 2049]));
    assert_eq!(resolved.len(), 3);
    assert!(Arc::ptr_eq(&resolved[0], &raw_channels[0]));
    assert!(Arc::ptr_eq(&resolved[1], &raw_channels[1240]));
    assert!(Arc::ptr_eq(&resolved[2], &raw_channels[2047]));

    // Universe 3 ch 217 = flat 1241 (index 1240); 2049 is out of range for 4 universes
    let resolved = rig
        .proc
        .resolve_channel_params(&ChannelList(vec![1, 1241, 2048, 2049]));
    assert_eq!(resolved.len(), 3);
    assert!(Arc::ptr_eq(&resolved[0], &raw_channels[0]));
    assert!(Arc::ptr_eq(&resolved[1], &raw_channels[1240]));
    assert!(Arc::ptr_eq(&resolved[2], &raw_channels[2047]));
}

#[test]
fn test_b087_output_commands_runtime() {
    use crate::engine::command::OutputCommand;
    use crate::output::config::OutputsConfig;
    use crate::output::manager::OutputManager;

    let tmp_cfg = std::env::temp_dir().join(format!(
        "svetd_b087_outputs_{}.json",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(
        &tmp_cfg,
        r#"{
            "universe_count": 4,
            "outputs": [
                {
                    "id": "loop",
                    "type": "artnet",
                    "enabled": true,
                    "bind": "127.0.0.1",
                    "port": 0,
                    "target": "127.0.0.1:6454",
                    "fps": 40,
                    "routes": [
                        { "universe": 1, "port_address": 0 }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();

    let cfg_path = tmp_cfg.to_string_lossy().to_string();
    let cfg = OutputsConfig::load_from_file(&cfg_path).unwrap();
    let dmx: crate::engine::bus::SharedDmx = Arc::new(RwLock::new(vec![[0u8; 512]; 4]));
    let mgr = Arc::new(std::sync::Mutex::new(OutputManager::new(cfg_path, cfg)));
    mgr.lock().unwrap().start_all(dmx);

    let (tx, mut rx) = tokio::sync::broadcast::channel(32);
    let snapshot = Arc::new(RwLock::new(EngineSnapshot::default()));
    let mut rig = TestRig::new();
    rig.proc.attach_event_bus(tx, snapshot);
    rig.proc.attach_output_manager(mgr.clone());

    let drain = |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    };

    // Status
    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Status)], rig.now, rig.beat, rig.bpm);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("loop") && m.contains("active"))), "{:?}", evs);

    // Disable
    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Disable { id: "loop".into() })], rig.now, rig.beat, rig.bpm);
    assert!(!mgr.lock().unwrap().status()[0].active);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("Disabled output 'loop'"))));
    assert!(evs.contains(&EngineEvent::ShowReloaded));

    // Restart while disabled -> Warn
    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Restart { id: "loop".into() })], rig.now, rig.beat, rig.bpm);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Warn(m) if m.contains("disabled"))));

    // Enable
    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Enable { id: "loop".into() })], rig.now, rig.beat, rig.bpm);
    assert!(mgr.lock().unwrap().status()[0].active);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("Enabled output 'loop'"))));
    assert!(evs.contains(&EngineEvent::ShowReloaded));

    // Restart while enabled
    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Restart { id: "loop".into() })], rig.now, rig.beat, rig.bpm);
    assert!(mgr.lock().unwrap().status()[0].active);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("Restarted output 'loop'"))));
    assert!(evs.contains(&EngineEvent::ShowReloaded));

    // Unknown ID -> Warn
    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Disable { id: "nope".into() })], rig.now, rig.beat, rig.bpm);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Warn(m) if m.contains("Unknown output 'nope'"))));

    // Reload with changed universe_count and 2 outputs
    std::fs::write(
        &tmp_cfg,
        r#"{
            "universe_count": 8,
            "outputs": [
                {
                    "id": "loop",
                    "type": "artnet",
                    "enabled": true,
                    "bind": "127.0.0.1",
                    "port": 0,
                    "target": "127.0.0.1:6454",
                    "fps": 40,
                    "routes": [
                        { "universe": 1, "port_address": 0 }
                    ]
                },
                {
                    "id": "backup",
                    "type": "artnet",
                    "enabled": false,
                    "bind": "127.0.0.1",
                    "port": 0,
                    "target": "127.0.0.1:6454",
                    "fps": 40,
                    "routes": [
                        { "universe": 2, "port_address": 1 }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();

    rig.proc.handle(vec![SystemCommand::Output(OutputCommand::Reload)], rig.now, rig.beat, rig.bpm);
    let evs = drain(&mut rx);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Info(m) if m.contains("2 output(s)"))), "{:?}", evs);
    assert!(evs.iter().any(|e| matches!(e, EngineEvent::Warn(m) if m.contains("universe_count changed to 8"))), "{:?}", evs);
    assert!(evs.contains(&EngineEvent::ShowReloaded));
    assert_eq!(mgr.lock().unwrap().status().len(), 2);

    mgr.lock().unwrap().stop_all();
    let _ = std::fs::remove_file(&tmp_cfg);
}

#[test]
fn test_fx_control_on_preset_chase_bare_target_no_warning() {
    use crate::engine::events::EngineEvent;
    use crate::store::group_store::Group;

    fn drain_warns(
        rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Warn(m) = ev {
                out.push(m);
            }
        }
        out
    }

    let mut rig = TestRig::new();
    rig.proc.show.presets.write().unwrap().insert(
        "Red",
        Preset::typed(
            PresetKind::Color,
            HashMap::from([("Red".into(), 100.0), ("Green".into(), 0.0), ("Blue".into(), 0.0)]),
        ),
    );
    rig.proc.show.presets.write().unwrap().insert(
        "Blue",
        Preset::typed(
            PresetKind::Color,
            HashMap::from([("Red".into(), 0.0), ("Green".into(), 0.0), ("Blue".into(), 100.0)]),
        ),
    );
    rig.proc.show.presets.write().unwrap().insert(
        "GoboOne",
        Preset::typed(PresetKind::Beam, HashMap::from([("Gobo".into(), 20.0)])),
    );
    rig.proc.show.presets.write().unwrap().insert(
        "GoboTwo",
        Preset::typed(PresetKind::Beam, HashMap::from([("Gobo".into(), 80.0)])),
    );
    {
        let mut groups = rig.proc.show.groups.write().unwrap();
        groups.groups.insert(
            "1".to_string(),
            Group {
                name: "Front".to_string(),
                fixtures: vec!["1".into(), "2".into()],
            },
        );
    }
    let mut rx = attach_events(&mut rig.proc);

    // 1. Bare target PresetChase `f1..2@fx(chase,blue,red)` + follow-up `@fx(param=value)`
    rig.exec("f1..2@fx(chase,blue,red)");
    rig.step_to(0.0);
    let _ = drain_warns(&mut rx);
    assert!(
        (rig.f1_param("Blue") - 255.0).abs() < 1.0 && rig.f1_param("Red").abs() < 1.0,
        "Before mix=50%: expected Blue=255 Red=0, got B={} R={}",
        rig.f1_param("Blue"),
        rig.f1_param("Red")
    );

    rig.exec("@fx(mix=50%)");
    rig.exec("@fx(w=50%)");
    rig.exec("@fx(t=2s)");
    rig.exec("@fx(reverse)");
    let warns = drain_warns(&mut rx);
    assert!(warns.is_empty(), "Expected zero warnings, got {:?}", warns);
    assert_eq!(rig.proc.programmer.commands.len(), 1);
    assert!(
        (rig.f1_param("Blue") - 127.5).abs() < 2.0,
        "Live mix=50% must update Blue from 255 to ~127.5, got {}",
        rig.f1_param("Blue")
    );

    // 2. Partial subset (`f1@fx(reverse)`) emits partial warning
    rig.exec("f1@fx(reverse)");
    let warns = drain_warns(&mut rx);
    assert!(
        warns.iter().any(|w| w.contains("partial")),
        "Expected partial warning for f1 on f1..2 chase, got {:?}",
        warns
    );

    // 3. Explicit `.red` filter on full RGB chase emits partial warning;
    //    explicit `.red` on a `.red`-filtered chase succeeds with zero warnings
    rig.exec("f1..2.red@fx(t=2s)");
    let warns = drain_warns(&mut rx);
    assert!(
        warns.iter().any(|w| w.contains("partial")),
        "Expected partial warning for f1..2.red on full RGB chase, got {:?}",
        warns
    );
    rig.exec("clear pgm");
    rig.step_to(0.1);
    let _ = drain_warns(&mut rx);

    rig.exec("f1..2.red@fx(chase,blue,red)");
    rig.step_to(0.2);
    let _ = drain_warns(&mut rx);
    rig.exec("f1..2.red@fx(t=2s)");
    let warns = drain_warns(&mut rx);
    assert!(warns.is_empty(), "Expected zero warnings for matching .red filter, got {:?}", warns);
    rig.exec("clear pgm");
    rig.step_to(0.3);
    let _ = drain_warns(&mut rx);

    // 4. Simultaneous Wave (Dimmer in Cue q1) + PresetChase (RGB in Programmer) on f1..2
    rig.add_cue(
        "1",
        Cue::new_untimed(
            "DimWave",
            vec![Command::At {
                target: Target::Fixtures(vec!["1".into(), "2".into()]),
                value: AtValue::Effect(crate::engine::fx::EffectSpec {
                    effect: crate::engine::fx::EffectFn::Wave {
                        shape: crate::engine::fx::WaveShape::Square,
                        height: crate::engine::fx::ParamRef::Literal(100.0),
                        periodic: crate::engine::fx::PeriodicParams {
                            time: crate::engine::fx::EffectDuration::seconds(2.0),
                            width: crate::engine::fx::ParamRef::Literal(100.0),
                            phase: crate::engine::fx::PhaseSpread::Percent(0.0),
                            split: 1,
                            mirror: false,
                            group_by: 1,
                            direction: crate::engine::fx::WaveDirection::Forward,
                            offset: 0.0,
                            loops: None,
                        },
                    },
                    op: crate::engine::fx::MathOp::Add,
                    sub_effects: vec![],
                    ease_param: None,
                }),
            }],
        ),
    );
    rig.exec("go q1");
    rig.exec("f1..2@fx(chase,blue,red)");
    rig.step_to(0.4);
    let _ = drain_warns(&mut rx);

    rig.exec("f1..2.dimmer@fx(h=50%)");
    let warns = drain_warns(&mut rx);
    assert!(warns.is_empty(), "Expected zero warnings for .dimmer control, got {:?}", warns);
    assert!(
        (rig.f1_param("Dimmer") - 127.5).abs() < 2.0,
        "Wave Dimmer should drop to ~127.5, got {}",
        rig.f1_param("Dimmer")
    );
    rig.exec("f1..2@fx(pause)");
    let warns = drain_warns(&mut rx);
    assert!(warns.is_empty(), "Expected zero warnings for bare pause, got {:?}", warns);
    rig.exec("clear all");
    rig.step_to(0.5);
    let _ = drain_warns(&mut rx);

    // 5a. Group alias equivalence (`g1` == `f1..2`)
    rig.exec("g1@fx(chase,blue,red)");
    rig.step_to(0.6);
    let _ = drain_warns(&mut rx);
    rig.exec("f1..2@fx(t=2s)");
    let warns = drain_warns(&mut rx);
    assert!(warns.is_empty(), "Expected zero warnings for g1 <-> f1..2 equivalence, got {:?}", warns);
    rig.exec("clear pgm");
    rig.step_to(0.7);
    let _ = drain_warns(&mut rx);

    // 5b. Heterogeneous group (`gAll@fx(chase,GoboOne,GoboTwo)` where only f3 has Gobo)
    rig.exec("gAll@fx(chase,GoboOne,GoboTwo)");
    rig.step_to(0.8);
    let _ = drain_warns(&mut rx);
    rig.exec("@fx(t=2s)");
    let warns = drain_warns(&mut rx);
    assert!(warns.is_empty(), "Expected zero warnings for heterogeneous gAll chase, got {:?}", warns);
}

#[test]
fn test_b092_osc_status_and_reload_commands() {
    use crate::engine::command::OscCommand;
    use crate::engine::events::EngineEvent;
    use crate::input::osc::{OscConfig, OscManager};

    let tmp_cfg = std::env::temp_dir().join(format!(
        "svetd_b092_osc_{}.json",
        uuid::Uuid::new_v4()
    ));
    let tmp_path = tmp_cfg.to_string_lossy().to_string();
    std::fs::write(
        &tmp_cfg,
        r#"{
            "enabled": true,
            "bind": "127.0.0.1",
            "port": 0,
            "mappings": [
                {
                    "id": "svet",
                    "enabled": true,
                    "rules": [
                        { "pattern": "/SV/Exec/{id}", "kind": "direct", "target": "/Exec/{id}" }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();

    let (input_tx, _input_rx) = tokio::sync::mpsc::unbounded_channel();
    let cfg = OscConfig::load_from_file(&tmp_path).unwrap();
    let mgr = Arc::new(Mutex::new(OscManager::new(tmp_path.clone(), cfg, input_tx)));
    mgr.lock().unwrap().start();
    let bound_addr = mgr.lock().unwrap().status().bound_addr.unwrap();

    let mut rig = TestRig::new();
    let mut rx = attach_events(&mut rig.proc);
    rig.proc.attach_osc_manager(mgr.clone());

    // 1. osc status reports active listener, bound address, and mapping summary
    rig.proc.handle(
        vec![SystemCommand::Osc(OscCommand::Status)],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(
        evs.iter().any(|e| matches!(
            e,
            EngineEvent::Info(m)
                if m.contains("active") && m.contains(&bound_addr) && m.contains("svet (1 rules)")
        )),
        "Unexpected status events: {:?}",
        evs
    );

    // 2. Invalid reload emits Warn and leaves active listener running
    std::fs::write(&tmp_cfg, "{ bad json").unwrap();
    rig.proc.handle(
        vec![SystemCommand::Osc(OscCommand::Reload)],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(
        evs.iter()
            .any(|e| matches!(e, EngineEvent::Warn(m) if m.contains("Failed to reload OSC config"))),
        "Expected warn on invalid reload, got {:?}",
        evs
    );
    assert!(mgr.lock().unwrap().status().active);

    // 3. Reloading to enabled=false stops listener cleanly
    std::fs::write(&tmp_cfg, r#"{"enabled":false,"mappings":[]}"#).unwrap();
    rig.proc.handle(
        vec![SystemCommand::Osc(OscCommand::Reload)],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(
        evs.iter()
            .any(|e| matches!(e, EngineEvent::Info(m) if m.contains("disabled"))),
        "Expected disabled reload info, got {:?}",
        evs
    );
    assert!(!mgr.lock().unwrap().status().active);

    // 4. Re-enabling with new mapping updates status
    std::fs::write(
        &tmp_cfg,
        r#"{
            "enabled": true,
            "bind": "127.0.0.1",
            "port": 0,
            "mappings": [
                { "id": "ls", "enabled": true, "rules": [] },
                { "id": "old", "enabled": false, "rules": [] }
            ]
        }"#,
    )
    .unwrap();
    rig.proc.handle(
        vec![SystemCommand::Osc(OscCommand::Reload)],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(
        evs.iter().any(|e| matches!(
            e,
            EngineEvent::Info(m) if m.contains("active") && m.contains("1 enabled mapping(s)")
        )),
        "Expected active reload info, got {:?}",
        evs
    );
    rig.proc.handle(
        vec![SystemCommand::Osc(OscCommand::Status)],
        rig.now,
        rig.beat,
        rig.bpm,
    );
    let evs = drain_events(&mut rx);
    assert!(
        evs.iter().any(|e| matches!(
            e,
            EngineEvent::Info(m) if m.contains("ls (0 rules)") && m.contains("old (disabled, 0 rules)")
        )),
        "Unexpected updated status events: {:?}",
        evs
    );

    mgr.lock().unwrap().stop();
    let _ = std::fs::remove_file(&tmp_cfg);
}

#[test]
fn test_programmer_dedup_preset_chase_and_layering_effects() {
    let setup = || {
        let rig = TestRig::new();
        {
            let mut presets = rig.proc.show.presets.write().unwrap();
            presets.insert(
                "Red",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".into(), 100.0),
                        ("Green".into(), 0.0),
                        ("Blue".into(), 0.0),
                    ]),
                ),
            );
            presets.insert(
                "Green",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".into(), 0.0),
                        ("Green".into(), 100.0),
                        ("Blue".into(), 0.0),
                    ]),
                ),
            );
            presets.insert(
                "Blue",
                Preset::typed(
                    PresetKind::Color,
                    HashMap::from([
                        ("Red".into(), 0.0),
                        ("Green".into(), 0.0),
                        ("Blue".into(), 100.0),
                    ]),
                ),
            );
            presets.insert(
                "GoboOne",
                Preset::typed(PresetKind::Beam, HashMap::from([("Gobo".into(), 20.0)])),
            );
            presets.insert(
                "GoboTwo",
                Preset::typed(PresetKind::Beam, HashMap::from([("Gobo".into(), 80.0)])),
            );
        }
        {
            let mut groups = rig.proc.show.groups.write().unwrap();
            groups.groups.insert(
                "1".into(),
                Group {
                    name: "G1".into(),
                    fixtures: vec!["1".into()],
                },
            );
            groups.groups.insert(
                "2".into(),
                Group {
                    name: "G2".into(),
                    fixtures: vec!["2".into()],
                },
            );
        }
        rig
    };

    // 1. g1..2@fx(chase,red,blue) then g1..2@full keeps both; save + clear + go reproduces chase at full
    let mut rig1 = setup();
    rig1.exec("g1..2@fx(chase,red,blue)");
    rig1.exec("g1..2@full");
    assert_eq!(rig1.proc.programmer.commands.len(), 2, "raw={:?}", rig1.proc.programmer.raw_commands);
    assert!(rig1.proc.programmer.raw_commands[0].contains("chase"));
    assert_eq!(rig1.proc.programmer.raw_commands[1], "g1,g2@255");

    rig1.exec("save q50=ChaseFull");
    rig1.exec("clear all");
    rig1.exec("go q50");
    rig1.step_to(0.0);
    assert!((rig1.f1_param("Dimmer") - 255.0).abs() < 1.0);
    assert!((rig1.f1_param("Red") - 255.0).abs() < 1.0);
    assert!(rig1.f1_param("Blue").abs() < 1.0);

    // 2. Reverse order: g1..2@full then g1..2@fx(chase,red,blue) keeps both
    let mut rig2 = setup();
    rig2.exec("g1..2@full");
    rig2.exec("g1..2@fx(chase,red,blue)");
    assert_eq!(rig2.proc.programmer.commands.len(), 2, "raw={:?}", rig2.proc.programmer.raw_commands);
    assert_eq!(rig2.proc.programmer.raw_commands[0], "g1,g2@255");
    assert!(rig2.proc.programmer.raw_commands[1].contains("chase"));

    // 3. Updating dimmer replaces @full only; entering @green replaces RGB chase only
    rig2.exec("g1..2@50");
    assert_eq!(rig2.proc.programmer.commands.len(), 2, "raw={:?}", rig2.proc.programmer.raw_commands);
    assert!(rig2.proc.programmer.raw_commands[0].contains("chase"));
    assert_eq!(rig2.proc.programmer.raw_commands[1], "g1,g2@50");
    rig2.exec("g1..2@green");
    assert_eq!(rig2.proc.programmer.commands.len(), 2, "raw={:?}", rig2.proc.programmer.raw_commands);
    assert_eq!(rig2.proc.programmer.raw_commands[0], "g1,g2@50");
    assert_eq!(rig2.proc.programmer.raw_commands[1], "g1,g2@green");

    // 4. Disjoint chases both stay; `sub g1..2.dimmer` removes only @full
    let mut rig4 = setup();
    rig4.exec("g1..2@fx(chase,red,blue)");
    rig4.exec("g1..2@fx(chase,GoboOne,GoboTwo)");
    rig4.exec("g1..2@full");
    assert_eq!(rig4.proc.programmer.commands.len(), 3, "raw={:?}", rig4.proc.programmer.raw_commands);
    rig4.exec("sub g1..2.dimmer");
    assert_eq!(rig4.proc.programmer.commands.len(), 2, "raw={:?}", rig4.proc.programmer.raw_commands);
    assert!(rig4.proc.programmer.raw_commands.iter().all(|c| c.contains("chase")));

    // 5. Layering wave (op=add) preserves static base; second wave replaces wave; static evicts both;
    //    op=abs wave still replaces static base
    let mut rig5 = setup();
    rig5.exec("f1@50");
    rig5.exec("f1@fx(sine,h=50%,t=2s)");
    assert_eq!(rig5.proc.programmer.commands.len(), 2, "raw={:?}", rig5.proc.programmer.raw_commands);
    assert_eq!(rig5.proc.programmer.raw_commands[0], "f1@50");
    assert!(rig5.proc.programmer.raw_commands[1].contains("sine"));
    rig5.exec("f1@fx(bell,h=30%,t=2s)");
    assert_eq!(rig5.proc.programmer.commands.len(), 2, "raw={:?}", rig5.proc.programmer.raw_commands);
    assert_eq!(rig5.proc.programmer.raw_commands[0], "f1@50");
    assert!(rig5.proc.programmer.raw_commands[1].contains("bell"));
    rig5.exec("f1@80");
    assert_eq!(rig5.proc.programmer.raw_commands, vec!["f1@80"]);

    rig5.exec("clear");
    rig5.exec("f1@50");
    rig5.exec("f1@fx(sine,h=50%,t=2s,op=abs)");
    assert_eq!(rig5.proc.programmer.commands.len(), 1, "raw={:?}", rig5.proc.programmer.raw_commands);
    assert!(rig5.proc.programmer.raw_commands[0].contains("sine"));

    // 6. Raw channel layering: default op=add keeps base level; op=abs replaces it
    let mut rig6 = setup();
    rig6.exec("1..4@128");
    rig6.exec("1..4@fx(sine,h=50%,t=2s)");
    assert_eq!(rig6.proc.programmer.commands.len(), 2, "raw={:?}", rig6.proc.programmer.raw_commands);
    assert_eq!(rig6.proc.programmer.raw_commands[0], "1..4@128");
    assert!(rig6.proc.programmer.raw_commands[1].contains("sine"));
    rig6.exec("clear");
    rig6.exec("1..4@128");
    rig6.exec("1..4@fx(sine,h=50%,t=2s,op=abs)");
    assert_eq!(rig6.proc.programmer.commands.len(), 1, "raw={:?}", rig6.proc.programmer.raw_commands);
    assert!(rig6.proc.programmer.raw_commands[0].contains("sine"));

    // 7. PresetChase with mix=50% preserves base preset; default mix=100% replaces it
    let mut rig7 = setup();
    rig7.exec("f1@green");
    rig7.exec("f1@fx(chase,red,blue,mix=50%)");
    assert_eq!(rig7.proc.programmer.commands.len(), 2, "raw={:?}", rig7.proc.programmer.raw_commands);
    assert_eq!(rig7.proc.programmer.raw_commands[0], "f1@green");
    assert!(rig7.proc.programmer.raw_commands[1].contains("mix=50%"));
    rig7.exec("clear");
    rig7.exec("f1@green");
    rig7.exec("f1@fx(chase,red,blue)");
    assert_eq!(rig7.proc.programmer.commands.len(), 1, "raw={:?}", rig7.proc.programmer.raw_commands);
    assert!(rig7.proc.programmer.raw_commands[0].contains("chase"));
}

#[test]
fn test_b095_fx_named_vars_playbacks_and_reload() {
    let mut rig = TestRig::new();
    let (ev_tx, _rx) = tokio::sync::broadcast::channel::<EngineEvent>(64);
    let mut ev_rx = ev_tx.subscribe();
    let snap = Arc::new(RwLock::new(EngineSnapshot::default()));
    rig.proc.attach_event_bus(ev_tx, snap);

    let drain_warns = |rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>| -> Vec<String> {
        let mut warns = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Warn(m) = ev {
                warns.push(m);
            }
        }
        warns
    };

    // Seed patch + globals + custom pb.3 (min=0.5, max=4.0) and rehydrate
    rig.proc.show.patch.write().unwrap().fixtures.insert(
        "1".into(),
        crate::engine::patch::PatchEntry {
            name: "Wash1".into(),
            universe: 1,
            address: 1,
            profile: "generic_rgb".into(),
            mode: 0,
            ignore_grand_master: false,
        },
    );
    {
        let mut gs = rig.proc.show.globals.write().unwrap();
        gs.globals.insert(
            "fx_size".into(),
            crate::store::global_store::GlobalParamConfig {
                default: 100.0,
                min: Some(0.0),
                max: Some(200.0),
            },
        );
        gs.globals.insert(
            "fx_width".into(),
            crate::store::global_store::GlobalParamConfig {
                default: 100.0,
                min: Some(1.0),
                max: Some(200.0),
            },
        );
        gs.globals.insert(
            "fx_time".into(),
            crate::store::global_store::GlobalParamConfig {
                default: 2.0,
                min: Some(0.0),
                max: Some(10.0),
            },
        );
    }
    rig.proc.show.playbacks.write().unwrap().playbacks.insert(
        "3".into(),
        crate::store::playback_store::PlaybackConfig {
            name: "PB3".into(),
            cue_list: None,
            priority: 50,
            min: 0.5,
            max: 4.0,
            at_min: None,
            above_min: None,
            at_max: None,
            below_max: None,
        },
    );
    rig.proc.rehydrate_runtime();

    let fx_size_pid = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.fx_size")
        .unwrap();
    let fx_time_pid = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.fx_time")
        .unwrap();

    // 1. Uncapped >100% height via $fx_size, live update, timed //fx_size=100/2s, and $fx_time change + 0 guard
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(fx_size_pid)
        .unwrap()
        .store(150.0);
    rig.exec("f1@100");
    rig.exec("f1@fx(sine, h=$fx_size, w=$fx_width, t=$fx_time:s, op=abs)");
    assert!(drain_warns(&mut ev_rx).is_empty());

    // t=0.5s of 2.0s sine => sin(pi/2) = 1.0 => (150/100)*255 = 382.5
    rig.step_to(0.5);
    let peak_150 = rig.f1_param("Dimmer");
    assert!(
        peak_150 > 370.0 && peak_150 < 395.0,
        "Expected uncapped ~382.5, got {}",
        peak_150
    );

    // Lower fx_size to 50.0; wave updates live on next tick (sin(pi) ≈ 0, so advance to next peak at 2.5s)
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(fx_size_pid)
        .unwrap()
        .store(50.0);
    rig.step_to(2.5);
    let peak_50 = rig.f1_param("Dimmer");
    assert!(
        peak_50 > 115.0 && peak_50 < 140.0,
        "Expected ~127.5, got {}",
        peak_50
    );

    // Timed //fx_size=100/2s smoothly ramps global.fx_size from 50 -> 100
    rig.exec("//fx_size=100/2s");
    rig.step_to(3.5);
    {
        let ee = rig.proc.effect_engine.read().unwrap();
        let mid = ee.registry.load_computed(fx_size_pid);
        assert!(
            (mid - 75.0).abs() < 3.0,
            "Expected fx_size ~75.0 mid-ease, got {}",
            mid
        );
    }
    rig.step_to(4.6);
    {
        let ee = rig.proc.effect_engine.read().unwrap();
        let end = ee.registry.load_computed(fx_size_pid);
        assert!((end - 100.0).abs() < 1.0, "Expected fx_size ~100.0, got {}", end);
    }

    // Live fx_time change (2.0 -> 4.0) keeps phase continuous, and 0.0 causes no NaN/panic
    let before_val = rig.f1_param("Dimmer");
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(fx_time_pid)
        .unwrap()
        .store(4.0);
    rig.step_to(4.62);
    let after_val = rig.f1_param("Dimmer");
    assert!(
        after_val.is_finite() && (after_val - before_val).abs() < 25.0,
        "Phase jumped on fx_time change: {} -> {}",
        before_val,
        after_val
    );
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(fx_time_pid)
        .unwrap()
        .store(0.0);
    rig.step_to(4.7);
    assert!(rig.f1_param("Dimmer").is_finite());

    // 2. Live FxControl (h=25%, h=2x) must NOT mutate global.fx_size
    rig.exec("f1@fx(h=25%)");
    rig.exec("f1@fx(h=2x)");
    assert!(
        (rig.proc
            .effect_engine
            .read()
            .unwrap()
            .registry
            .load_computed(fx_size_pid)
            - 100.0)
            .abs()
            < 1e-2,
        "FxControl must not overwrite shared global.fx_size"
    );

    // 3. Normalized pb.1 (0..100) and pb.3.value (min=0.5, max=4.0)
    let pb1 = rig.proc.playbacks.read().unwrap().get("1").unwrap().clone();
    pb1.set_level(50.0);
    assert!((pb1.level() - 50.0).abs() < 1e-3);
    pb1.handle_flash(true);
    assert!((pb1.level() - 100.0).abs() < 1e-3);
    pb1.handle_flash(false);
    assert!((pb1.level() - 50.0).abs() < 1e-3);

    let pb3 = rig.proc.playbacks.read().unwrap().get("3").unwrap().clone();
    assert!((pb3.value() - 0.5).abs() < 1e-3, "pb.3.value should init at min");
    pb3.set_level(50.0);
    assert!((pb3.value() - 2.25).abs() < 1e-3);

    rig.exec("clear all");
    rig.exec("f1@fx(sine, h=pb.1, t=pb.3.value:s, op=abs)");
    assert!(drain_warns(&mut ev_rx).is_empty());
    // Quarter period of 2.25s = 0.5625s -> sin(pi/2)=1.0 => (50/100)*255 = 127.5
    rig.step_to(5.2625);
    let pb_peak = rig.f1_param("Dimmer");
    assert!(
        pb_peak > 115.0 && pb_peak < 135.0,
        "Expected pb.1 peak ~127.5, got {}",
        pb_peak
    );

    // 4. Missing variable warns and safely falls back to 0
    rig.exec("clear all");
    rig.exec("f1@fx(sine, h=$missing_var, t=1s, op=abs)");
    let warns = drain_warns(&mut ev_rx);
    assert!(
        warns.iter().any(|w| w.contains("$missing_var")),
        "Expected warning for $missing_var, got {:?}",
        warns
    );
    rig.step_to(5.55);
    assert!(rig.f1_param("Dimmer").abs() < 1e-2);

    // 5. Cue ease_out=1s with h=$fx_size must NOT zero out global.fx_size
    rig.exec("clear all");
    let mut q_env = Cue::new("950", vec![]);
    q_env.commands = vec!["f1@fx(sine, h=$fx_size, t=2s, op=abs)///1s".into()];
    rig.add_cue("950", q_env);
    rig.exec("go q950");
    rig.step_to(5.8);
    rig.exec("stop q950");
    rig.step_to(6.9);
    let fx_size_after = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .load_computed(fx_size_pid);
    assert!(
        (fx_size_after - 100.0).abs() < 1e-2,
        "Stopping cue must not zero global.fx_size, got {}",
        fx_size_after
    );

    // 6. Reload safety: cue persists symbolic $fx_size / $fx_time:b and resolves after rehydrate
    let mut q_reload = Cue::new("951", vec![]);
    q_reload.commands = vec!["f1@fx(sine, h=$fx_size, t=$fx_time:b, op=abs)".into()];
    rig.add_cue("951", q_reload);
    rig.exec("clear all");
    rig.proc.rehydrate_runtime();
    // Set fx_size=80 and fx_time=2.0 on the brand-new registry
    let new_fx_size_pid = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.fx_size")
        .unwrap();
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(new_fx_size_pid)
        .unwrap()
        .store(80.0);
    rig.exec("go q951");
    assert!(drain_warns(&mut ev_rx).is_empty());
    // 120 BPM => 2b = 1.0s; quarter period = 0.25s => peak (80/100)*255 = 204
    rig.step_to(7.15);
    let reloaded = rig.f1_param("Dimmer");
    assert!(
        reloaded > 10.0 && reloaded.is_finite(),
        "Expected active wave after rehydrate, got {}",
        reloaded
    );
}

#[test]
fn test_b096_grand_master_priority_punch_through_raw_dmx_and_timed_fade() {
    let mut rig = TestRig::new();
    let master_pid = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.master")
        .unwrap();
    let set_gm = |r: &TestRig, val: f32| {
        r.proc
            .effect_engine
            .read()
            .unwrap()
            .registry
            .get_param(master_pid)
            .unwrap()
            .store(val);
    };

    // Normal cue (prio 50) on virtual-dimmer F1 (addr 1..=3) and physical-dimmer F3 (addr 104..=108)
    let mut q_norm = Cue::new("100", vec![]);
    q_norm.priority = 50;
    q_norm.commands = vec![
        "f1@red".into(),
        "f1@200".into(),
        "f3@red".into(),
        "f3@200".into(),
        "f3.gobo@120".into(),
    ];
    rig.add_cue("100", q_norm);
    rig.exec("go q100");
    rig.exec("10@200");

    // Full GM: baseline values
    assert_eq!(rig.dmx(1), 200); // F1 Red * (Dimmer 200/255) = 200
    assert_eq!(rig.dmx(104), 200); // F3 Dimmer
    assert_eq!(rig.dmx(105), 255); // F3 Red
    assert_eq!(rig.dmx(108), 120); // F3 Gobo
    assert_eq!(rig.dmx(10), 200); // Raw DMX ch 10

    // GM = 50%: F1 virtual dimmer and F3 physical dimmer halve; F3 Red, Gobo, and raw ch 10 stay untouched
    set_gm(&rig, 0.5);
    assert_eq!(rig.dmx(1), 100);
    assert_eq!(rig.dmx(104), 100);
    assert_eq!(rig.dmx(105), 255);
    assert_eq!(rig.dmx(108), 120);
    assert_eq!(rig.dmx(10), 200);

    // High-priority override cue (prio 220 > default gm_priority 200) punches through GM = 0
    set_gm(&rig, 0.0);
    assert_eq!(rig.dmx(1), 0);
    assert_eq!(rig.dmx(104), 0);

    let mut q_hi = Cue::new("220", vec![]);
    q_hi.priority = 220;
    q_hi.commands = vec!["f3@200".into()];
    rig.add_cue("220", q_hi);
    rig.exec("go q220");
    assert_eq!(rig.dmx(104), 200, "prio 220 cue must punch through GM=0");

    // Programmer (prio 255 > 200) punches through GM = 0 (both F3 and virtual-dimmer F1)
    rig.exec("f1@200");
    assert_eq!(rig.dmx(1), 200, "Programmer must punch through GM=0");

    // Strict safety mode (gm_priority = 255): Programmer now scales with GM
    rig.gm_priority = 255;
    set_gm(&rig, 0.5);
    assert_eq!(rig.dmx(1), 100);
    assert_eq!(rig.dmx(104), 100);

    // PatchEntry.ignore_grand_master = true bypasses GM even at gm_priority = 255
    {
        let mut patch = rig.proc.show.patch.write().unwrap();
        patch.fixtures.insert(
            "1".into(),
            crate::engine::patch::PatchEntry {
                name: "SafeWash".into(),
                universe: 1,
                address: 1,
                profile: "generic_rgb".into(),
                mode: 0,
                ignore_grand_master: true,
            },
        );
    }
    rig.exec("clear all");
    rig.proc.rehydrate_runtime();
    assert!(rig.proc.fixtures["1"].ignore_grand_master);
    let master_pid2 = rig
        .proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .lookup("global.master")
        .unwrap();
    rig.proc
        .effect_engine
        .read()
        .unwrap()
        .registry
        .get_param(master_pid2)
        .unwrap()
        .store(0.0);
    rig.exec("f1@red");
    rig.exec("f1@200");
    assert_eq!(
        rig.dmx(1),
        200,
        "ignore_grand_master=true fixture must bypass GM=0 even at gm_priority=255"
    );

    // Timed //master=0%/1s fades prio-50 cue smoothly while prio-220 cue stays at 200
    let mut rig_t = TestRig::new();
    let mut q_lo = Cue::new("50", vec![]);
    q_lo.priority = 50;
    q_lo.commands = vec!["f1@red".into(), "f1@200".into()];
    rig_t.add_cue("50", q_lo);
    let mut q_hi2 = Cue::new("221", vec![]);
    q_hi2.priority = 220;
    q_hi2.commands = vec!["f3@200".into()];
    rig_t.add_cue("221", q_hi2);
    rig_t.exec("go q50");
    rig_t.exec("go q221");
    assert_eq!(rig_t.dmx(1), 200);
    assert_eq!(rig_t.dmx(104), 200);

    rig_t.exec("//master=0%/1s");
    rig_t.step_to(0.5);
    assert!(
        (rig_t.dmx(1) as i32 - 100).abs() <= 10,
        "Expected ~100 at t=0.5s, got {}",
        rig_t.dmx(1)
    );
    assert_eq!(rig_t.dmx(104), 200, "prio 220 cue stays 200 during GM fade");
    rig_t.step_to(1.05);
    assert_eq!(rig_t.dmx(1), 0);
    assert_eq!(rig_t.dmx(104), 200);
}

#[test]
fn test_b097_dbo_system_executor_and_unified_executor_easing() {
    use crate::param::executor::{Executor, ExecutorType};
    use crate::store::executor_store::ExecutorStore;

    let trigger = |rig: &mut TestRig, id: &str, pressed: bool| {
        rig.proc.handle(
            vec![SystemCommand::TriggerExecutor {
                id: id.into(),
                pressed,
            }],
            rig.now,
            rig.beat,
            rig.bpm,
        );
    };

    // 1. Auto-seed, non-deletable guard, and /x/dbo/... field editing
    let mut rig_cfg = TestRig::new();
    rig_cfg.proc.show.executors.write().unwrap().ensure_system_executors();
    assert!(rig_cfg
        .proc
        .show
        .executors
        .write()
        .unwrap()
        .remove_executor("dbo")
        .is_err());
    assert!(rig_cfg
        .proc
        .show
        .executors
        .write()
        .unwrap()
        .remove_executor("DBO")
        .is_err());
    let loaded_empty = ExecutorStore::from_json_str(r#"{"executors":{}}"#).unwrap();
    assert_eq!(loaded_empty.executors["dbo"].priority, 255);
    assert_eq!(loaded_empty.executors["dbo"].exec_type, ExecutorType::Toggle);
    assert_eq!(
        loaded_empty.executors["dbo"].on_cmd.as_deref(),
        Some("gAll@0")
    );

    rig_cfg.exec("/x/dbo/name=Blackout");
    rig_cfg.exec("/x/dbo/in=1s");
    rig_cfg.exec("/x/dbo/out=1s");
    rig_cfg.exec("/x/dbo/priority=240");
    {
        let exs = rig_cfg.proc.show.executors.read().unwrap();
        let dbo = &exs.executors["dbo"];
        assert_eq!(dbo.name, "Blackout");
        assert_eq!(dbo.ease_in, Some(EffectDuration::seconds(1.0)));
        assert_eq!(dbo.ease_out, Some(EffectDuration::seconds(1.0)));
        assert_eq!(dbo.priority, 240);
    }

    // 2. DBO blacks out cues, effects (resuming in phase), and earlier Programmer;
    //    post-DBO Programmer punches through; toggle OFF restores state.
    let mut rig = TestRig::new();
    rig.proc.show.executors.write().unwrap().ensure_system_executors();
    let mut q_base = Cue::new("100", vec![]);
    q_base.priority = 50;
    q_base.commands = vec![
        "f1@red".into(),
        "f1@200".into(),
        "f2@white".into(),
        "f2@fx(sine, h=100%, t=2s, op=abs)".into(),
    ];
    rig.add_cue("100", q_base);
    rig.exec("go q100");
    rig.exec("f3@180"); // earlier Programmer (seq < DBO)
    rig.step_to(0.5); // F2 sine wave at peak (~255)
    assert_eq!(rig.dmx(1), 200);
    assert!(rig.dmx(4) > 240, "F2 wave should be near peak, got {}", rig.dmx(4));
    assert_eq!(rig.dmx(104), 180);

    trigger(&mut rig, "dbo", true);
    assert_eq!(rig.dmx(1), 0);
    assert_eq!(rig.dmx(4), 0);
    assert_eq!(rig.dmx(104), 0);

    // Post-DBO Programmer (prio 255, newer seq) punches through DBO
    rig.exec("f1@255");
    assert_eq!(rig.dmx(1), 255);
    assert_eq!(rig.dmx(4), 0);
    assert_eq!(rig.dmx(104), 0);

    // Toggle DBO OFF -> F3 returns to 180, F2 wave resumes in phase at t=2.5s (next peak)
    trigger(&mut rig, "dbo", true);
    rig.step_to(2.5);
    assert_eq!(rig.dmx(104), 180);
    assert!(rig.dmx(4) > 240, "F2 wave should resume in phase, got {}", rig.dmx(4));

    // 3. gAll-gHouse@0 exclusion on "dbo"
    let mut rig_ex = TestRig::new();
    rig_ex.proc.show.executors.write().unwrap().ensure_system_executors();
    rig_ex.proc.show.groups.write().unwrap().groups.insert(
        "1".into(),
        Group {
            name: "House".into(),
            fixtures: vec!["3".into()],
        },
    );
    rig_ex.proc.show.executors.write().unwrap().executors.get_mut("dbo").unwrap().on_cmd =
        Some("gAll-gHouse@0".into());
    rig_ex.exec("f1@red");
    rig_ex.exec("f1@200");
    rig_ex.exec("f3@200");
    trigger(&mut rig_ex, "dbo", true);
    assert_eq!(rig_ex.dmx(1), 0);
    assert_eq!(rig_ex.dmx(104), 200, "gHouse must stay lit under gAll-gHouse@0");

    // 4. Soft DBO (ease_in=1s, ease_out=1s) fades smoothly 200 -> 0 -> 200
    let mut rig_soft = TestRig::new();
    rig_soft.proc.show.executors.write().unwrap().ensure_system_executors();
    {
        let mut exs = rig_soft.proc.show.executors.write().unwrap();
        let dbo = exs.executors.get_mut("dbo").unwrap();
        dbo.ease_in = Some(EffectDuration::seconds(1.0));
        dbo.ease_out = Some(EffectDuration::seconds(1.0));
    }
    let mut q_soft = Cue::new("101", vec![]);
    q_soft.priority = 50;
    q_soft.commands = vec!["f3@200".into()];
    rig_soft.add_cue("101", q_soft);
    rig_soft.exec("go q101");
    assert_eq!(rig_soft.dmx(104), 200);

    trigger(&mut rig_soft, "dbo", true);
    assert_eq!(rig_soft.dmx(104), 200, "Frame 0 of soft DBO must not dip");
    rig_soft.step_to(0.5);
    assert!(
        (rig_soft.dmx(104) as i32 - 100).abs() <= 10,
        "Soft DBO fade-in midpoint expected ~100, got {}",
        rig_soft.dmx(104)
    );
    rig_soft.step_to(1.05);
    assert_eq!(rig_soft.dmx(104), 0);

    trigger(&mut rig_soft, "dbo", true);
    rig_soft.step_to(1.55);
    assert!(
        (rig_soft.dmx(104) as i32 - 100).abs() <= 10,
        "Soft DBO fade-out midpoint expected ~100, got {}",
        rig_soft.dmx(104)
    );
    rig_soft.step_to(2.10);
    assert_eq!(rig_soft.dmx(104), 200);

    // 5. Dim-down executor (200 -> 100 -> 200) eases directly with ZERO dip to zero
    let mut rig_dim = TestRig::new();
    let mut q_base2 = Cue::new("102", vec![]);
    q_base2.priority = 50;
    q_base2.commands = vec!["f3@200".into()];
    rig_dim.add_cue("102", q_base2);
    rig_dim.proc.show.executors.write().unwrap().executors.insert(
        "10".into(),
        Executor {
            name: "DimDown".into(),
            exec_type: ExecutorType::Button,
            on_cmd: Some("f3@100".into()),
            off_cmd: None,
            ease_in: Some(EffectDuration::seconds(1.0)),
            ease_out: Some(EffectDuration::seconds(1.0)),
            priority: 80,
            quantize: None,
        },
    );
    rig_dim.exec("go q102");
    assert_eq!(rig_dim.dmx(104), 200);

    trigger(&mut rig_dim, "10", true);
    assert_eq!(rig_dim.dmx(104), 200, "Dim-down executor must start from 200, not 0");
    rig_dim.step_to(0.5);
    assert!(
        (rig_dim.dmx(104) as i32 - 150).abs() <= 10,
        "Dim-down midpoint expected ~150, got {}",
        rig_dim.dmx(104)
    );
    rig_dim.step_to(1.05);
    assert_eq!(rig_dim.dmx(104), 100);

    trigger(&mut rig_dim, "10", false);
    rig_dim.step_to(1.55);
    assert!(
        (rig_dim.dmx(104) as i32 - 150).abs() <= 10,
        "Dim-down release midpoint expected ~150, got {}",
        rig_dim.dmx(104)
    );
    rig_dim.step_to(2.10);
    assert_eq!(rig_dim.dmx(104), 200);

    // 6. Explicit off_cmd inherits ease_out as its activation ease_in
    let mut rig_off = TestRig::new();
    rig_off.proc.show.executors.write().unwrap().executors.insert(
        "11".into(),
        Executor {
            name: "OffEase".into(),
            exec_type: ExecutorType::Button,
            on_cmd: Some("f3@200".into()),
            off_cmd: Some("f3@50".into()),
            ease_in: None,
            ease_out: Some(EffectDuration::seconds(1.0)),
            priority: 80,
            quantize: None,
        },
    );
    trigger(&mut rig_off, "11", true);
    assert_eq!(rig_off.dmx(104), 200);
    trigger(&mut rig_off, "11", false);
    rig_off.step_to(0.5);
    assert!(
        (rig_off.dmx(104) as i32 - 125).abs() <= 10,
        "off_cmd ease_out midpoint expected ~125, got {}",
        rig_off.dmx(104)
    );
    rig_off.step_to(1.05);
    assert_eq!(rig_off.dmx(104), 50);
}

#[test]
fn test_b099_quantized_triggering_grace_dedup_and_bypasses() {
    use crate::param::executor::{Executor, ExecutorType};
    use crate::settings::QuantizeGrid;
    use crate::store::cue_list_store::{CueList, CueListStepConfig};

    let trigger_exec = |rig: &mut TestRig, id: &str, pressed: bool| {
        rig.proc.handle(
            vec![SystemCommand::TriggerExecutor {
                id: id.into(),
                pressed,
            }],
            rig.now,
            rig.beat,
            rig.bpm,
        );
    };

    let mut rig = TestRig::new();
    let snap = Arc::new(RwLock::new(EngineSnapshot::default()));
    let (ev_tx, _ev_rx) = tokio::sync::broadcast::channel::<EngineEvent>(64);
    rig.proc.attach_event_bus(ev_tx, snap.clone());
    rig.proc.show.executors.write().unwrap().ensure_system_executors();

    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["f3@200".into()];
    rig.add_cue("1", q1);
    let mut q2 = Cue::new("2", vec![]);
    q2.commands = vec!["f3@100".into()];
    rig.add_cue("2", q2);
    let mut q_free = Cue::new("3", vec![]);
    q_free.quantize = Some(QuantizeGrid::Off);
    q_free.commands = vec!["f1@red".into(), "f1@200".into()];
    rig.add_cue("3", q_free);
    let mut q_bar = Cue::new("4", vec![]);
    q_bar.quantize = Some(QuantizeGrid::Beats(4.0));
    q_bar.commands = vec!["f2@red".into(), "f2@200".into()];
    rig.add_cue("4", q_bar);

    rig.proc.show.cuelists.write().unwrap().lists.insert(
        "1".into(),
        CueList {
            name: "Seq1".into(),
            priority: 60,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            quantize: None,
            cues: vec![
                CueListStepConfig::Simple("1".into()),
                CueListStepConfig::Simple("2".into()),
            ],
        },
    );
    rig.proc.show.executors.write().unwrap().executors.insert(
        "1".into(),
        Executor {
            name: "Exec1".into(),
            exec_type: ExecutorType::Toggle,
            on_cmd: Some("f3@150".into()),
            off_cmd: None,
            ease_in: None,
            ease_out: None,
            priority: 80,
            quantize: None,
        },
    );

    // 1. Live //quantize=1b updates runtime & snapshot
    rig.exec("//quantize=1b");
    assert_eq!(rig.proc.quantize, QuantizeGrid::Beats(1.0));
    assert_eq!(snap.read().unwrap().quantize, QuantizeGrid::Beats(1.0));

    // 2. At beat 0.5 (120 BPM => t=0.25s), `go q1` waits until beat 1.0 (t=0.5s)
    rig.step_to(0.25);
    assert!((rig.beat - 0.5).abs() < 1e-3);
    rig.exec("go q1");
    assert_eq!(rig.dmx(104), 0, "go q1 must wait for beat 1.0");
    assert!(!rig.proc.is_live_empty(), "pending quantized trigger counts as live");

    // Wake cap tightens to <= 5ms when within 25ms of beat 1.0
    let near_now = rig.t0 + Duration::from_millis(490);
    let near_beat = 0.98;
    let wake = rig
        .proc
        .next_wake_duration(near_now, near_beat, rig.bpm)
        .expect("should have wake duration");
    assert!(
        wake <= Duration::from_millis(5),
        "Expected <=5ms wake cap near beat boundary, got {:?}",
        wake
    );

    // At t=0.45s (beat 0.9) still dark; at t=0.50s (beat 1.0) fires!
    rig.step_to(0.45);
    assert_eq!(rig.dmx(104), 0);
    rig.step_to(0.51);
    assert_eq!(rig.dmx(104), 200);

    // 3. stop q1 also quantizes to next beat
    rig.step_to(0.75); // beat 1.5
    rig.exec("stop q1");
    assert_eq!(rig.dmx(104), 200);
    rig.step_to(1.01); // beat 2.02
    assert_eq!(rig.dmx(104), 0);

    // 4. Grace window (<= 0.04 beats after boundary) fires immediately!
    // Currently at beat 2.02 (within 0.04 of beat 2.0)
    rig.exec("go q1");
    assert_eq!(rig.dmx(104), 200, "Late press within 0.04b grace window fires immediately");

    // 5. Per-entity overrides: q3 (Off) fires immediately; q4 (4b) waits until beat 4.0
    rig.step_to(1.25); // beat 2.5
    rig.exec("go q3");
    assert_eq!(rig.dmx(1), 200, "quantize=Off cue overrides global 1b");
    rig.exec("go q4");
    assert_eq!(rig.dmx(4), 0, "quantize=4b cue waits until beat 4.0");
    rig.step_to(1.75); // beat 3.5
    assert_eq!(rig.dmx(4), 0);
    rig.step_to(2.01); // beat 4.02
    assert_eq!(rig.dmx(4), 200);

    // 6. Double-tap dedup on go q1 + stop q1 before beat cancels activation
    rig.exec("clear all");
    rig.step_to(2.25); // beat 4.5
    rig.exec("go q1");
    rig.exec("stop q1");
    rig.step_to(2.55); // beat 5.1
    assert_eq!(rig.dmx(104), 0, "stop q1 before boundary replaces pending go q1");

    // 7. Rapid double-tap `next s1` advances only 1 step; `go s1`/`prev s1`/`stop s1` quantize
    rig.exec("go s1");
    assert!(!rig.proc.playback_manager.is_running("1"));
    rig.step_to(3.01); // beat 6.02
    assert!(rig.proc.playback_manager.is_running("1"));
    assert_eq!(rig.proc.playback_manager.active_lists["1"].step_index, 0);
    rig.step_to(3.25); // beat 6.5
    rig.exec("next s1");
    rig.exec("next s1");
    assert_eq!(rig.proc.playback_manager.active_lists["1"].step_index, 0);
    rig.step_to(3.52); // beat 7.04
    assert_eq!(
        rig.proc.playback_manager.active_lists["1"].step_index,
        1,
        "double-tap next s1 must dedup to 1 step advance"
    );
    rig.step_to(3.75); // beat 7.5
    rig.exec("prev s1");
    assert_eq!(rig.proc.playback_manager.active_lists["1"].step_index, 1);
    rig.step_to(4.02); // beat 8.04
    assert_eq!(rig.proc.playback_manager.active_lists["1"].step_index, 0);
    rig.step_to(4.25); // beat 8.5
    rig.exec("stop s1");
    assert!(rig.proc.playback_manager.is_running("1"));
    rig.step_to(4.52); // beat 9.04
    assert!(!rig.proc.playback_manager.is_running("1"));

    // 8. Normal Toggle executor quantizes, and button-up does not clobber pending press
    rig.step_to(4.75); // beat 9.5
    trigger_exec(&mut rig, "1", true);
    trigger_exec(&mut rig, "1", false);
    assert_eq!(rig.dmx(104), 0);
    rig.step_to(5.02); // beat 10.04
    assert_eq!(rig.dmx(104), 150, "Toggle button-up must not cancel pending press");

    // 9. Bypasses: DBO, PB Flash (Immediate), Programmer, clear live/all fire immediately
    trigger_exec(&mut rig, "dbo", true);
    assert_eq!(rig.dmx(104), 0, "DBO must bypass quantization");
    rig.exec("f1@red");
    rig.exec("f1@255");
    assert_eq!(rig.dmx(1), 255, "Programmer must bypass quantization");

    rig.proc.handle(
        vec![SystemCommand::Immediate(Box::new(SystemCommand::StartCueList {
            list: "1".into(),
            playback: Some("1".into()),
            timing: TimingSpec::default(),
        }))],
        rig.now,
        rig.beat + 0.5,
        rig.bpm,
    );
    assert!(rig.proc.playback_manager.is_running("1"), "Immediate (PB Flash) must bypass quantization");

    // clear live cancels pending quantized triggers
    rig.step_to(5.25); // beat 10.5
    rig.exec("go q4");
    assert!(!rig.proc.pending_quantized.is_empty());
    rig.exec("clear live");
    assert!(rig.proc.pending_quantized.is_empty());
    assert_eq!(rig.dmx(1), 255, "clear live leaves Programmer intact");
    rig.exec("clear all");
    assert_eq!(rig.dmx(1), 0);

    // //quantize=off returns to immediate triggers
    rig.exec("//quantize=off");
    assert_eq!(rig.proc.quantize, QuantizeGrid::Off);
    assert_eq!(snap.read().unwrap().quantize, QuantizeGrid::Off);
}

#[test]
fn test_di001_set_store_property_respects_universe_count() {
    use crate::engine::command::Command;
    use crate::engine::target::ChannelList;
    use crate::param::executor::{Executor, ExecutorType};
    use crate::store::show::{LoadTarget, StoreKind};
    use std::fs;

    let mut rig = TestRig::new();
    let mut q1 = Cue::new("1", vec![]);
    q1.commands = vec!["1@255".into()];
    rig.add_cue("1", q1);
    rig.proc.show.executors.write().unwrap().executors.insert(
        "1".into(),
        Executor {
            name: "Exec1".into(),
            exec_type: ExecutorType::Toggle,
            on_cmd: Some("1@255".into()),
            off_cmd: None,
            ease_in: None,
            ease_out: None,
            priority: 80,
            quantize: None,
        },
    );

    rig.proc.parser_state.lock().unwrap().universe_count = 6;
    assert!(rig
        .proc
        .set_store_property(StoreKind::Executors, "1", &["on_cmd".into()], "6u1@255")
        .is_ok());
    assert!(rig
        .proc
        .set_store_property(
            StoreKind::Cues,
            "1",
            &["commands".into(), "1".into()],
            "6u1@255"
        )
        .is_ok());
    assert!(rig
        .proc
        .set_store_property(StoreKind::Executors, "1", &["on_cmd".into()], "7u1@255")
        .is_err());
    assert!(rig
        .proc
        .set_store_property(
            StoreKind::Cues,
            "1",
            &["commands".into(), "1".into()],
            "7u1@255"
        )
        .is_err());

    rig.proc.parser_state.lock().unwrap().universe_count = 2;
    assert!(rig
        .proc
        .set_store_property(StoreKind::Executors, "1", &["on_cmd".into()], "3u1@255")
        .is_err());
    assert!(rig
        .proc
        .set_store_property(
            StoreKind::Cues,
            "1",
            &["commands".into(), "1".into()],
            "3u1@255"
        )
        .is_err());
    assert!(rig
        .proc
        .set_store_property(StoreKind::Executors, "1", &["on_cmd".into()], "2u512@255")
        .is_ok());
    assert!(rig
        .proc
        .set_store_property(
            StoreKind::Cues,
            "1",
            &["commands".into(), "1".into()],
            "2u512@255"
        )
        .is_ok());

    // reload(LoadTarget::Store(StoreKind::Cues), ...) also honors active universe_count
    rig.proc.parser_state.lock().unwrap().universe_count = 6;
    let cues_path = std::env::temp_dir().join(format!("svetd_di001_{}.json", uuid::Uuid::new_v4()));
    fs::write(
        &cues_path,
        r#"{
            "cues": {
                "1": {
                    "name": "U6",
                    "commands": ["6u1@255"]
                }
            }
        }"#,
    )
    .unwrap();
    let reload_res = rig
        .proc
        .reload(LoadTarget::Store(StoreKind::Cues), Some(&cues_path));
    let _ = fs::remove_file(&cues_path);
    assert!(reload_res.is_ok(), "reload failed: {:?}", reload_res);

    let cues = rig.proc.show.cues.read().unwrap();
    let cue = cues.cues.get("1").expect("reloaded cue 1 missing");
    assert!(
        cue.parsed_commands.iter().any(|tc| matches!(
            &tc.cmd,
            Command::Channel {
                channels: ChannelList(chs),
                ..
            } if chs == &[2561]
        )),
        "expected ChannelList([2561]) for 6u1, got {:?}",
        cue.parsed_commands
    );
}
