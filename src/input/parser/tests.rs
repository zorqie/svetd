use super::*;
use crate::engine::command::{
    AtValue, ChannelValue, Command, Hold, TimedCommand, TimingSpec,
};
use crate::engine::fx::{Easing, EffectDuration, EffectFn, ParamRef};
use crate::engine::target::ChannelList;
use crate::store::cue_store::Cue;

fn parse_one(s: &str) -> Result<TimedCommand, String> {
    let mut state = ParserState::default();
    let mut resolver = |p: &str, n: &str| format!("{}{}", p, n);
    let cmds = parse_command(s, &mut state, &mut resolver)?
        .ok_or_else(|| "None".to_string())?;
    cmds.into_iter().next().ok_or_else(|| "Empty".to_string())
}

#[test]
fn test_parser_timing_slots() {
    // 1@100 -> all None
    let tc = parse_one("1@100").unwrap();
    assert_eq!(tc.timing, TimingSpec::default());

    // 1@100/2s -> in=2s
    let tc = parse_one("1@100/2s").unwrap();
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
    assert_eq!(tc.timing.delay, None);
    assert_eq!(tc.timing.hold, None);
    assert_eq!(tc.timing.ease_out, None);

    // 1@100/1s/2s -> delay=1s, in=2s
    let tc = parse_one("1@100/1s/2s").unwrap();
    assert_eq!(tc.timing.delay, Some(EffectDuration::seconds(1.0)));
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));

    // 1@100//2s//5s -> delay=None, in=2s, hold=None (until release), out=5s
    let tc = parse_one("1@100//2s//5s").unwrap();
    assert_eq!(tc.timing.delay, None);
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
    assert_eq!(tc.timing.hold, None);
    assert_eq!(tc.timing.ease_out, Some(EffectDuration::seconds(5.0)));

    // 1@100///1s/4s -> hold=For(1s), out=4s
    let tc = parse_one("1@100///1s/4s").unwrap();
    assert_eq!(tc.timing.delay, None);
    assert_eq!(tc.timing.ease_in, None);
    assert_eq!(tc.timing.hold, Some(Hold::For(EffectDuration::seconds(1.0))));
    assert_eq!(tc.timing.ease_out, Some(EffectDuration::seconds(4.0)));

    // 1@100/0 -> explicit Some(0), distinct from None
    let tc = parse_one("1@100/0").unwrap();
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(0.0)));

    // 3 slots and 5 slots -> error
    assert!(parse_one("1@100/1s/2s/3s").is_err());
    assert!(parse_one("1@100/1/1/1/1/1").is_err());
}

fn parse_many(s: &str, state: &mut ParserState) -> Result<Vec<TimedCommand>, String> {
    let mut resolver = |p: &str, n: &str| format!("{}{}", p, n);
    parse_command(s, state, &mut resolver)?
        .ok_or_else(|| "None".to_string())
}

#[test]
fn test_parser_semantic_and_fx_with_slashes() {
    // f1@red/2s -> At{Preset("red")} + in=2s
    let tc = parse_one("f1@red/2s").unwrap();
    assert!(matches!(
        tc.cmd,
        Command::At {
            value: AtValue::Preset(ref c),
            ..
        } if c == "red"
    ));
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));

    // f1@fx(bell,100%,1:2b) -> parses 0.5b inside fx()
    let tc = parse_one("f1@fx(bell,100%,1:2b)").unwrap();
    if let Command::At {
        value: AtValue::Effect(spec),
        ..
    } = tc.cmd
    {
        if let EffectFn::Wave { time, .. } = spec.effect {
            assert_eq!(time, EffectDuration::beats(0.5));
        } else {
            panic!("Expected Wave");
        }
    } else {
        panic!("Expected At::Effect");
    }

    // P2-5: f1@fx(bell,100%,1b)/2s -> At{Effect} with ease_in = 2s
    let tc = parse_one("f1@fx(bell,100%,1b)/2s").unwrap();
    assert!(matches!(tc.cmd, Command::At { value: AtValue::Effect(_), .. }));
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
}

#[test]
fn test_cp1_to_cp14_command_model() {
    // CP1: f1@50
    let cmds = parse_many("f1@50", &mut ParserState::default()).unwrap();
    assert_eq!(
        cmds,
        vec![TimedCommand::untimed(Command::At {
            target: Target::Fixtures(vec!["F1".into()]),
            value: AtValue::Level(50.0),
        })]
    );

    // CP2: f1@full; f1@50%
    let full = parse_one("f1@full").unwrap();
    assert!(matches!(
        full.cmd,
        Command::At {
            value: AtValue::Level(v),
            ..
        } if (v - 255.0).abs() < 1e-4
    ));
    let pct = parse_one("f1@50%").unwrap();
    assert!(matches!(
        pct.cmd,
        Command::At {
            value: AtValue::Level(v),
            ..
        } if (v - 127.5).abs() < 1e-4
    ));

    // CP3: f1,f2@Red preserves case
    let tc = parse_one("f1,f2@Red").unwrap();
    assert_eq!(
        tc.cmd,
        Command::At {
            target: Target::Fixtures(vec!["F1".into(), "F2".into()]),
            value: AtValue::Preset("Red".into()),
        }
    );

    // CP4: f1@orange -> Preset("orange")
    let tc = parse_one("f1@orange").unwrap();
    assert_eq!(
        tc.cmd,
        Command::At {
            target: Target::Fixtures(vec!["F1".into()]),
            value: AtValue::Preset("orange".into()),
        }
    );

    // CP5: gTop,f2@Blue -> one At with Mixed(Fixtures, Groups)
    let cmds = parse_many("gTop,f2@Blue", &mut ParserState::default()).unwrap();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0].cmd,
        Command::At {
            target: Target::Mixed(_),
            value: AtValue::Preset(name),
        } if name == "Blue"
    ));

    // CP6: 1..3@100
    let tc = parse_one("1..3@100").unwrap();
    assert_eq!(
        tc.cmd,
        Command::Channel {
            channels: ChannelList(vec![1, 2, 3]),
            value: ChannelValue::Level(100.0),
        }
    );

    // CP7: 1,f2@50/2s -> Channel + At, both with in=2s
    let cmds = parse_many("1,f2@50/2s", &mut ParserState::default()).unwrap();
    assert_eq!(cmds.len(), 2);
    assert_eq!(
        cmds[0].cmd,
        Command::Channel {
            channels: ChannelList(vec![1]),
            value: ChannelValue::Level(50.0),
        }
    );
    assert_eq!(
        cmds[1].cmd,
        Command::At {
            target: Target::Fixtures(vec!["F2".into()]),
            value: AtValue::Level(50.0),
        }
    );
    assert_eq!(cmds[0].timing.ease_in, Some(EffectDuration::seconds(2.0)));
    assert_eq!(cmds[1].timing.ease_in, Some(EffectDuration::seconds(2.0)));

    // CP8: 1@Red; 1,f2@Red -> Err
    assert!(parse_many("1@Red", &mut ParserState::default()).is_err());
    assert!(parse_many("1,f2@Red", &mut ParserState::default()).is_err());

    // CP9: fx on fixture vs channel
    assert!(matches!(
        parse_one("f1@fx(tri,h=100%,t=1s,op=abs)").unwrap().cmd,
        Command::At {
            value: AtValue::Effect(_),
            ..
        }
    ));
    assert!(matches!(
        parse_one("1@fx(tri,h=100%,t=1s,op=abs)").unwrap().cmd,
        Command::Channel {
            value: ChannelValue::Effect(_),
            ..
        }
    ));

    // CP10: saved_effects wins over presets
    let spec = match parse_one("1@fx(tri,h=100%,t=1s,op=abs)").unwrap().cmd {
        Command::Channel {
            value: ChannelValue::Effect(s),
            ..
        } => s,
        _ => unreachable!(),
    };
    let mut state = ParserState::default();
    state.saved_effects.insert("Red".into(), spec);
    let cmds = parse_many("f1@Red", &mut state).unwrap();
    assert!(matches!(
        cmds[0].cmd,
        Command::At {
            value: AtValue::Effect(_),
            ..
        }
    ));

    // CP11: f1.green@100
    let tc = parse_one("f1.green@100").unwrap();
    assert_eq!(
        tc.cmd,
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["F1".into()])),
                vec!["Green".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );

    // CP12: 1.green@100 -> Err
    assert!(parse_one("1.green@100").is_err());

    // CP13: timing slots on fx for fixture and channel
    let tc_fx_f = parse_one("f1@fx(tri,h=100%,t=1s,op=abs)/2s").unwrap();
    assert!(matches!(tc_fx_f.cmd, Command::At { value: AtValue::Effect(_), .. }));
    assert_eq!(tc_fx_f.timing.ease_in, Some(EffectDuration::seconds(2.0)));
    let tc_fx_c = parse_one("1@fx(tri,h=100%,t=1s,op=abs)/2s").unwrap();
    assert!(matches!(tc_fx_c.cmd, Command::Channel { value: ChannelValue::Effect(_), .. }));
    assert_eq!(tc_fx_c.timing.ease_in, Some(EffectDuration::seconds(2.0)));

    // CP14: 1,f2 then @50 -> reused & split
    let mut st14 = ParserState::default();
    assert_eq!(parse_many("1,f2", &mut st14).unwrap().len(), 0);
    let cmds14 = parse_many("@50", &mut st14).unwrap();
    assert_eq!(cmds14.len(), 2);
    assert!(matches!(cmds14[0].cmd, Command::Channel { .. }));
    assert!(matches!(cmds14[1].cmd, Command::At { .. }));
}

#[test]
fn test_system_commands_with_timings() {
    let mut st = ParserState::default();
    let cmds = parse_command_line_with_state("go q1/5s", &mut st).unwrap().unwrap();
    assert!(matches!(
        &cmds[0],
        SystemCommand::AddCue {
            timing,
            ..
        } if timing.ease_in == Some(EffectDuration::seconds(5.0))
    ));

    let cmds = parse_command_line_with_state("stop q1/3s", &mut st).unwrap().unwrap();
    assert!(matches!(
        &cmds[0],
        SystemCommand::RemoveCue {
            cue,
            timing,
            ..
        } if cue == "q1" && timing.ease_out == Some(EffectDuration::seconds(3.0))
    ));

    let cmds = parse_command_line_with_state("stop q1/1s/3s", &mut st).unwrap().unwrap();
    assert!(matches!(
        &cmds[0],
        SystemCommand::RemoveCue {
            timing,
            ..
        } if timing.hold == Some(Hold::For(EffectDuration::seconds(1.0)))
            && timing.ease_out == Some(EffectDuration::seconds(3.0))
    ));

    let cmds = parse_command_line_with_state("clear/2s", &mut st).unwrap().unwrap();
    assert!(matches!(
        &cmds[0],
        SystemCommand::ClearWorkspace {
            workspace,
            timing,
        } if workspace == "pgm" && timing.ease_out == Some(EffectDuration::seconds(2.0))
    ));

    let cmds = parse_command_line_with_state("next s1", &mut st).unwrap().unwrap();
    assert!(matches!(&cmds[0], SystemCommand::NextCueList { list, .. } if list == "s1"));

    let cmds = parse_command_line_with_state("prev s1", &mut st).unwrap().unwrap();
    assert!(matches!(&cmds[0], SystemCommand::PrevCueList { list, .. } if list == "s1"));

    let cmds = parse_command_line_with_state("pause s3", &mut st).unwrap().unwrap();
    assert!(matches!(&cmds[0], SystemCommand::PauseCueList { list } if list == "s3"));
    assert!(parse_command_line_with_state("pause s3/2s", &mut st).is_err());

    // B030: `sub q11` is rejected inside persisted cue commands
    let mut st_b030 = ParserState::default();
    let mut id_resolver = |p: &str, n: &str| format!("{}{}", p, n);
    assert!(parse_command("sub q11", &mut st_b030, &mut id_resolver).is_err());

    // B031: `sub <target>[/[hold]/out][?]`
    assert!(matches!(
        &parse_command_line_with_state("sub f5", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, timing }
            if workspace == "pgm"
            && *target == Target::Fixtures(vec!["F5".into()])
            && timing.is_empty()
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub f1..4/2s", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, timing }
            if workspace == "pgm"
            && *target == Target::Fixtures(vec!["F1".into(), "F2".into(), "F3".into(), "F4".into()])
            && timing.ease_out == Some(EffectDuration::seconds(2.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub f3.red/1s/2s", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, timing }
            if workspace == "pgm"
            && *target == Target::WithParameters(
                Box::new(Target::Fixtures(vec!["F3".into()])),
                vec!["Red".into()]
            )
            && timing.hold == Some(Hold::For(EffectDuration::seconds(1.0)))
            && timing.ease_out == Some(EffectDuration::seconds(2.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub g1", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, .. }
            if workspace == "pgm" && *target == Target::Groups(vec!["g1".into()])
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub 1..4", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, .. }
            if workspace == "pgm" && *target == Target::Channels(ChannelList(vec![1, 2, 3, 4]))
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub f5?", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, .. }
            if workspace == "blind" && *target == Target::Fixtures(vec!["F5".into()])
    ));
    assert!(parse_command_line_with_state("sub bogus", &mut st).is_err());
    assert!(parse_command_line_with_state("sub ", &mut st).is_err());
}

#[test]
fn test_p2_1_ratio_beat_notation() {
    use crate::settings::TimeUnit;

    assert_eq!(EffectDuration::parse_str("1:2b"), Some(EffectDuration::beats(0.5)));
    assert_eq!(EffectDuration::parse_str("1:4b"), Some(EffectDuration::beats(0.25)));
    assert_eq!(EffectDuration::parse_str("1:16b"), Some(EffectDuration::beats(0.0625)));
    assert_eq!(EffectDuration::parse_str("3:4b"), Some(EffectDuration::beats(0.75)));
    assert_eq!(EffectDuration::parse_str("1/2b"), None);
    assert_eq!(EffectDuration::parse_str("1:0b"), None);
    assert_eq!(
        EffectDuration::parse_str_with_default("1:4", TimeUnit::Beats),
        Some(EffectDuration::beats(0.25))
    );
    // Ratios without `b` do not apply to Seconds default
    assert_eq!(EffectDuration::parse_str_with_default("1:4", TimeUnit::Seconds), None);

    let tc = parse_one("f1@fx(tri,h=100%,t=1:4b,op=abs)").unwrap();
    match tc.cmd {
        Command::At {
            value: AtValue::Effect(spec),
            ..
        } => match spec.effect {
            EffectFn::Wave { time, .. } => {
                assert_eq!(time, EffectDuration::beats(0.25));
            }
            _ => panic!("Expected Wave"),
        },
        _ => panic!("Expected At::Effect"),
    }
}

#[test]
fn test_p2_1_default_time_unit_and_raw_normalization() {
    use crate::engine::command::CueOrId;
    use crate::settings::TimeUnit;

    // 1. Default Seconds: unitless slots normalize with `s` in stored cue commands
    let mut st_sec = ParserState::default();
    st_sec.default_time_unit = TimeUnit::Seconds;
    let cmds = parse_command_line_with_state("f1@full/2/3/4/5", &mut st_sec)
        .unwrap()
        .unwrap();
    let stored_sec = match &cmds[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => {
            assert_eq!(cue.commands, vec!["f1@full/2s/3s/4s/5s".to_string()]);
            assert_eq!(cue.parsed_commands[0].timing.delay, Some(EffectDuration::seconds(2.0)));
            assert_eq!(cue.parsed_commands[0].timing.ease_in, Some(EffectDuration::seconds(3.0)));
            assert_eq!(cue.parsed_commands[0].timing.hold, Some(Hold::For(EffectDuration::seconds(4.0))));
            assert_eq!(cue.parsed_commands[0].timing.ease_out, Some(EffectDuration::seconds(5.0)));
            cue.commands[0].clone()
        }
        _ => panic!("Expected AddCue"),
    };

    let cmds_partial = parse_command_line_with_state("f1@full//2//4", &mut st_sec)
        .unwrap()
        .unwrap();
    match &cmds_partial[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => assert_eq!(cue.commands, vec!["f1@full//2s//4s".to_string()]),
        _ => panic!("Expected AddCue"),
    }

    let cmds_fx_sec = parse_command_line_with_state("f1@fx(tri,100%,2)", &mut st_sec)
        .unwrap()
        .unwrap();
    match &cmds_fx_sec[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => assert_eq!(cue.commands, vec!["f1@fx(tri,100%,2s)".to_string()]),
        _ => panic!("Expected AddCue"),
    }

    // 2. Default Beats: unitless slots & fx duration & go/stop default to Beats and normalize with `b`
    let mut st_beats = ParserState::default();
    st_beats.default_time_unit = TimeUnit::Beats;
    let cmds_b = parse_command_line_with_state("f1@full/2/3/4/5", &mut st_beats)
        .unwrap()
        .unwrap();
    match &cmds_b[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => {
            assert_eq!(cue.commands, vec!["f1@full/2b/3b/4b/5b".to_string()]);
            assert_eq!(cue.parsed_commands[0].timing.delay, Some(EffectDuration::beats(2.0)));
            assert_eq!(cue.parsed_commands[0].timing.ease_in, Some(EffectDuration::beats(3.0)));
            assert_eq!(cue.parsed_commands[0].timing.hold, Some(Hold::For(EffectDuration::beats(4.0))));
            assert_eq!(cue.parsed_commands[0].timing.ease_out, Some(EffectDuration::beats(5.0)));
        }
        _ => panic!("Expected AddCue"),
    }

    let cmds_ratio = parse_command_line_with_state("f1@full/1:4", &mut st_beats)
        .unwrap()
        .unwrap();
    match &cmds_ratio[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => {
            assert_eq!(cue.commands, vec!["f1@full/0.25b".to_string()]);
            assert_eq!(cue.parsed_commands[0].timing.ease_in, Some(EffectDuration::beats(0.25)));
        }
        _ => panic!("Expected AddCue"),
    }

    let cmds_go = parse_command_line_with_state("go q1/2", &mut st_beats)
        .unwrap()
        .unwrap();
    assert!(matches!(
        &cmds_go[0],
        SystemCommand::AddCue { timing, .. } if timing.ease_in == Some(EffectDuration::beats(2.0))
    ));

    let cmds_stop = parse_command_line_with_state("stop q1/3", &mut st_beats)
        .unwrap()
        .unwrap();
    assert!(matches!(
        &cmds_stop[0],
        SystemCommand::RemoveCue { timing, .. } if timing.ease_out == Some(EffectDuration::beats(3.0))
    ));

    // 3. Changing default_time_unit to Beats does not alter previously normalized `s` command
    let re_parsed = parse_many(&stored_sec, &mut st_beats).unwrap();
    assert_eq!(re_parsed[0].timing.delay, Some(EffectDuration::seconds(2.0)));
    assert_eq!(re_parsed[0].timing.ease_in, Some(EffectDuration::seconds(3.0)));
    assert_eq!(re_parsed[0].timing.hold, Some(Hold::For(EffectDuration::seconds(4.0))));
    assert_eq!(re_parsed[0].timing.ease_out, Some(EffectDuration::seconds(5.0)));
}

#[test]
fn test_p2_5_fx_envelope_and_inline_param_timing() {
    use crate::engine::command::CueOrId;
    use crate::settings::TimeUnit;

    // 1. Full envelope slots on @fx(...)
    let tc = parse_one("f1@fx(bell,h=100%,t=1s)/1s/2s/3s/4s").unwrap();
    assert_eq!(tc.timing.delay, Some(EffectDuration::seconds(1.0)));
    assert_eq!(tc.timing.ease_in, Some(EffectDuration::seconds(2.0)));
    assert_eq!(tc.timing.hold, Some(Hold::For(EffectDuration::seconds(3.0))));
    assert_eq!(tc.timing.ease_out, Some(EffectDuration::seconds(4.0)));

    // 2. Inline param timing on rnd: f1@fx(rnd, 100/2s, sine, 1:2b)
    let tc2 = parse_one("f1@fx(rnd, 100/2s, sine, 1:2b)").unwrap();
    match tc2.cmd {
        Command::At {
            value: AtValue::Effect(spec),
            ..
        } => {
            assert_eq!(spec.sub_effects.len(), 1);
            assert_eq!(
                spec.sub_effects[0].effect,
                EffectFn::Ease {
                    from_val: Some(0.0),
                    to_val: 100.0,
                    duration: EffectDuration::seconds(2.0),
                    easing: Easing::Linear,
                }
            );
            assert_eq!(
                spec.effect,
                EffectFn::Random {
                    min: ParamRef::Literal(0.0),
                    max: ParamRef::SubEffect(0),
                    duration: EffectDuration::beats(0.5),
                    easing: Easing::Sine,
                    zero_return: false,
                    beat_offset: 0.0,
                }
            );
        }
        _ => panic!("Expected At::Effect"),
    }

    // 3. Inline param timing on wave: f1@fx(bell, 100%/2s, 1:2b)
    let tc3 = parse_one("f1@fx(bell, 100%/2s, 1:2b)").unwrap();
    match tc3.cmd {
        Command::At {
            value: AtValue::Effect(spec),
            ..
        } => {
            assert_eq!(spec.sub_effects.len(), 1);
            assert!(matches!(
                spec.effect,
                EffectFn::Wave {
                    height: ParamRef::SubEffect(0),
                    time: EffectDuration::Beats(ParamRef::Literal(b)),
                    ..
                } if (b - 0.5).abs() < 1e-4
            ));
            assert!(matches!(
                spec.sub_effects[0].effect,
                EffectFn::Ease { to_val, .. } if (to_val - 100.0).abs() < 1e-4
            ));
        }
        _ => panic!("Expected At::Effect"),
    }

    // 4. ease_param=min + validation errors (and legacy cycle rejected)
    let tc4 = parse_one("f1@fx(rnd, 100, 255, 1s, ease_param=min)/2s").unwrap();
    match tc4.cmd {
        Command::At {
            value: AtValue::Effect(spec),
            ..
        } => assert_eq!(spec.ease_param, Some("min".to_string())),
        _ => panic!("Expected At::Effect"),
    }
    assert!(parse_one("f1@fx(rnd, 100, 255, 1s, ease_param=bogus)").is_err());
    assert!(parse_one("f1@fx(rnd, 0, 100/abc, 1s)").is_err());
    assert!(parse_one("f1@fx(cycle,0,255,1s)").is_err());

    // 5. Normalization of bare unitless inline param & fx duration + envelope slots
    let mut st_sec = ParserState::default();
    st_sec.default_time_unit = TimeUnit::Seconds;
    let cmds_s = parse_command_line_with_state("f1@fx(rnd,0,100/2,1:2b)/3", &mut st_sec)
        .unwrap()
        .unwrap();
    match &cmds_s[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => assert_eq!(cue.commands, vec!["f1@fx(rnd,0,100/2s,1:2b)/3s".to_string()]),
        _ => panic!("Expected AddCue"),
    }

    let mut st_beats = ParserState::default();
    st_beats.default_time_unit = TimeUnit::Beats;
    let cmds_b = parse_command_line_with_state("f1@fx(bell,100%/2,2)", &mut st_beats)
        .unwrap()
        .unwrap();
    match &cmds_b[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => assert_eq!(cue.commands, vec!["f1@fx(bell,100%/2b,2b)".to_string()]),
        _ => panic!("Expected AddCue"),
    }
}

#[test]
fn test_post_phase2_cli_and_cue_parsing_parity() {
    use crate::engine::command::CueOrId;
    use crate::settings::TimeUnit;
    use crate::store::cue_list_store::CueListStore;
    use crate::store::cue_store::CueStore;
    use crate::store::effect_store::EffectStore;
    use crate::store::executor_store::ExecutorStore;
    use crate::store::preset_store::PresetStore;

    // 1. CLI <-> Cue reload parity across Phase 2 additions (normalized raw reloads identically even after unit flip)
    let cases = [
        ("f1@Locate", TimeUnit::Seconds, "f1@Locate"),
        ("f1@full/1:4b", TimeUnit::Seconds, "f1@full/0.25b"),
        ("f1@fx(rnd, 100/2s, sine, 1:2b)", TimeUnit::Seconds, "f1@fx(rnd,100/2s,sine,1:2b)"),
        ("f1@fx(rnd, 100, 255, 1s, ease_param=min)/2s", TimeUnit::Seconds, "f1@fx(rnd,100,255,1s,ease_param=min)/2s"),
        ("1..3@fx(bell, 100%/2, 1:4)/3", TimeUnit::Beats, "1..3@fx(bell,100%/2b,1:4b)/3b"),
        ("f1@50/2?", TimeUnit::Seconds, "f1@50/2s"),
    ];

    for (raw_cli, unit, expected_norm) in cases {
        let mut st = ParserState::default();
        st.default_time_unit = unit;
        let cmds = parse_command_line_with_state(raw_cli, &mut st)
            .unwrap()
            .unwrap();
        let cli_cue = match &cmds[0] {
            SystemCommand::AddCue {
                workspace,
                cue: CueOrId::Cue(c),
                ..
            } => {
                if raw_cli.ends_with('?') {
                    assert_eq!(workspace, "blind");
                } else {
                    assert_eq!(workspace, "pgm");
                }
                c.clone()
            }
            _ => panic!("Expected AddCue(Cue) for {}", raw_cli),
        };
        assert_eq!(cli_cue.commands, vec![expected_norm.to_string()]);

        // Reload via Cue::parse_raw_commands_with_id under an opposite default_time_unit -> identical AST!
        let mut st_flip = ParserState::default();
        st_flip.default_time_unit = if unit == TimeUnit::Seconds {
            TimeUnit::Beats
        } else {
            TimeUnit::Seconds
        };
        let mut reloaded = Cue::new("reloaded", vec![]);
        reloaded.commands = cli_cue.commands.clone();
        reloaded.parse_raw_commands_with_id("reloaded", &st_flip);
        assert_eq!(reloaded.parsed_commands, cli_cue.parsed_commands, "Parity failed for {}", raw_cli);

        // Also re-parse directly under opposite unit via parse_command
        let direct_flip = parse_many(&cli_cue.commands[0], &mut st_flip).unwrap();
        assert_eq!(direct_flip, cli_cue.parsed_commands);
    }

    // 2. Bare target selection sets last_target without pushing an empty Cue into Programmer,
    //    and omitted/dot follow-up targets normalize into self-contained stored commands.
    let mut st_sel = ParserState::default();
    assert!(parse_command_line_with_state("f1", &mut st_sel).unwrap().is_none());
    let follow = parse_command_line_with_state("@50", &mut st_sel)
        .unwrap()
        .unwrap();
    let follow_cue = match &follow[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(c),
            ..
        } => c.clone(),
        _ => panic!("Expected AddCue"),
    };
    assert_eq!(follow_cue.commands, vec!["F1@50".to_string()]);
    assert!(matches!(
        &follow_cue.parsed_commands[0].cmd,
        Command::At { target: Target::Fixtures(f), value: AtValue::Level(v) }
            if f == &vec!["F1".to_string()] && (*v - 50.0).abs() < 1e-4
    ));
    let mut reloaded_follow = Cue::new("reloaded_follow", vec![]);
    reloaded_follow.commands = follow_cue.commands.clone();
    reloaded_follow.parse_raw_commands_with_id("reloaded_follow", &st_sel);
    assert_eq!(reloaded_follow.parsed_commands, follow_cue.parsed_commands);

    let dot_follow = parse_command_line_with_state(".blue@100/2", &mut st_sel)
        .unwrap()
        .unwrap();
    let dot_cue = match &dot_follow[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(c),
            ..
        } => c.clone(),
        _ => panic!("Expected AddCue"),
    };
    assert_eq!(dot_cue.commands, vec!["F1.blue@100/2s".to_string()]);
    let mut reloaded_dot = Cue::new("reloaded_dot", vec![]);
    reloaded_dot.commands = dot_cue.commands.clone();
    reloaded_dot.parse_raw_commands_with_id("reloaded_dot", &st_sel);
    assert_eq!(reloaded_dot.parsed_commands, dot_cue.parsed_commands);

    assert!(parse_command_line_with_state("1,f2", &mut st_sel).unwrap().is_none());
    let mixed_follow = parse_command_line_with_state("@50", &mut st_sel)
        .unwrap()
        .unwrap();
    let mixed_cue = match &mixed_follow[0] {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(c),
            ..
        } => c.clone(),
        _ => panic!("Expected AddCue"),
    };
    assert_eq!(mixed_cue.commands, vec!["1,F2@50".to_string()]);
    let mut reloaded_mixed = Cue::new("reloaded_mixed", vec![]);
    reloaded_mixed.commands = mixed_cue.commands.clone();
    reloaded_mixed.parse_raw_commands_with_id("reloaded_mixed", &st_sel);
    assert_eq!(reloaded_mixed.parsed_commands, mixed_cue.parsed_commands);

    // 3. New Phase 2 system commands & removed "top blind"
    let mut st_sys = ParserState::default();
    assert!(matches!(
        &parse_command_line_with_state("pause s3", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::PauseCueList { list } if list == "s3"
    ));
    assert!(matches!(
        &parse_command_line_with_state("next s3/1:2b", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::NextCueList { list, timing }
            if list == "s3" && timing.ease_in == Some(EffectDuration::beats(0.5))
    ));
    assert!(matches!(
        &parse_command_line_with_state("prev s3/1s/2s/3s/4s", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::PrevCueList { list, timing }
            if list == "s3" && timing.ease_out == Some(EffectDuration::seconds(4.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("stop blind/2s", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::RemoveCue { cue, timing, .. }
            if cue == "blind" && timing.ease_out == Some(EffectDuration::seconds(2.0))
    ));
    assert!(parse_command_line_with_state("top blind", &mut st_sys).is_err());

    // 4. All default config/show/*.json files load cleanly
    let effects = EffectStore::load_from_file("config/show/effects.json", TimeUnit::Seconds);
    let mut load_state = ParserState::default();
    load_state.saved_effects = effects.parsed_specs();
    assert!(load_state.saved_effects.contains_key("fx3"));
    let cues = CueStore::load_from_file("config/show/cues.json", &load_state);
    assert!(!cues.cues.is_empty());
    let cue_lists = CueListStore::load_from_file("config/show/cuelists.json").unwrap();
    assert!(!cue_lists.lists.is_empty());
    let presets = PresetStore::load_from_file("config/show/presets.json");
    assert!(presets.get("Locate").is_some());
    let execs = ExecutorStore::load_from_file("config/show/executors.json");
    assert!(execs.executors.contains_key("x1"));
}

#[test]
fn test_b036_cell_cell_range_and_cell_group_parsing() {
    use crate::engine::profile::OflProfile;

    let profile = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let f4 = Arc::new(Fixture::new("F4", 1, profile, 0));
    let fixtures = HashMap::from([("F4".to_string(), f4)]);

    let mut st = ParserState::default();
    st.set_fixture_cells(&fixtures);

    let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state).unwrap().unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: crate::engine::command::CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            _ => panic!("Expected AddCue for {}", line),
        }
    };

    // Single cell preset
    assert_eq!(
        extract_cmd("f4.p3@green", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["F4.P3".into()]),
            value: AtValue::Preset("green".into()),
        }
    );

    // Cell range expansion + format_cli round trip
    let expected_p1_16: Vec<String> = (1..=16).map(|i| format!("F4.P{}", i)).collect();
    let p_range = extract_cmd("f4.p1..16@red", &mut st);
    assert_eq!(
        p_range,
        Command::At {
            target: Target::Fixtures(expected_p1_16.clone()),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(TimedCommand::untimed(p_range).format_cli(), "F4.P1..16@red");

    // Cell group stays unexpanded (for sequential chase spread in processor)
    match extract_cmd("f4.rgb@fx(tri,h=100%,t=1s,op=abs)", &mut st) {
        Command::At {
            target,
            value: AtValue::Effect(_),
        } => assert_eq!(target, Target::Fixtures(vec!["F4.RGB".into()])),
        other => panic!("Unexpected: {:?}", other),
    }

    // Single cell + explicit param
    assert_eq!(
        extract_cmd("f4.p3.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["F4.P3".into()])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );

    // Cell range + explicit param + format_cli round trip
    let range_red = extract_cmd("f4.p1..16.red@100", &mut st);
    assert_eq!(
        range_red,
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(expected_p1_16)),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );
    assert_eq!(
        TimedCommand::untimed(range_red).format_cli(),
        "F4.P1..16.Red@100"
    );

    // Non-cell params on parent keep working unchanged
    assert_eq!(
        extract_cmd("f4.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["F4".into()])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );
    assert_eq!(
        extract_cmd("f4.red.green@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["F4".into()])),
                vec!["Red".into(), "Green".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );

    // Beams cell group and Beam_1..12 range
    assert_eq!(
        extract_cmd("f4.beams@Warm_White", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["F4.Beams".into()]),
            value: AtValue::Preset("Warm_White".into()),
        }
    );
    let expected_beams: Vec<String> = (1..=12).map(|i| format!("F4.Beam_{}", i)).collect();
    let beam_cmd = extract_cmd("f4.beam_1..12@100", &mut st);
    assert_eq!(
        beam_cmd,
        Command::At {
            target: Target::Fixtures(expected_beams),
            value: AtValue::Level(100.0),
        }
    );
    assert_eq!(
        TimedCommand::untimed(beam_cmd).format_cli(),
        "F4.Beam_1..12@100"
    );

    // Invalid cell range fails to parse
    assert!(parse_command_line_with_state("f4.p1..99@red", &mut st).is_err());

    // `sub f4.p3` resolves target to F4.P3
    let sub_cmds = parse_command_line_with_state("sub f4.p3", &mut st)
        .unwrap()
        .unwrap();
    assert!(matches!(
        &sub_cmds[0],
        SystemCommand::RemoveTarget {
            target: Target::Fixtures(fxs),
            ..
        } if fxs == &vec!["F4.P3".to_string()]
    ));
}

#[test]
fn test_g30_cli_target_validation_and_lenient_cues() {
    use crate::engine::profile::OflProfile;
    use crate::store::group_store::Group;

    let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
    let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let fixtures = Arc::new(HashMap::from([
        ("F1".to_string(), Arc::new(Fixture::new("F1", 1, rgb.clone(), 0))),
        ("F2".to_string(), Arc::new(Fixture::new("F2", 4, rgb, 0))),
        ("F4".to_string(), Arc::new(Fixture::new("F4", 21, bar, 0))),
    ]));

    let mut gs = GroupStore::default();
    gs.groups.insert(
        "g1".into(),
        Group {
            name: "Top".into(),
            heads: vec!["F1".into(), "F2".into()],
        },
    );
    let group_store = Arc::new(RwLock::new(gs));

    let mut st = ParserState::default();
    st.fixtures = Some(fixtures.clone());
    st.group_store = Some(group_store);
    st.set_fixture_cells(&fixtures);

    // Rejected unresolvable/malformed CLI targets
    for bad in [
        "grwega89@gy897",
        "g999@100",
        "sub g999",
        "f999@100",
        "fbogus@100",
        "sub f999",
        "f50..60@50",
        "f1.bogus@100",
        "f4.p99@red",
        "f4.p3.bogus@100",
        "gTop.bogus@100",
        "0@100",
        "513@100",
        "1..600@100",
        "10..2@100",
        "f5..2@100",
        "f@100",
        "g@100",
        "123abc@100",
        "1.green@100",
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected CLI parse error for `{}`",
            bad
        );
    }

    let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state)
            .unwrap_or_else(|e| panic!("Unexpected error for `{}`: {}", line, e))
            .unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: crate::engine::command::CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            _ => panic!("Expected AddCue for `{}`", line),
        }
    };

    // Unknown right-hand preset on valid target remains accepted
    assert_eq!(
        extract_cmd("f1@gy897", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["F1".into()]),
            value: AtValue::Preset("gy897".into()),
        }
    );

    // Fixture range with gap filters to patched fixtures
    assert_eq!(
        extract_cmd("f1..4@50", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["F1".into(), "F2".into(), "F4".into()]),
            value: AtValue::Level(50.0),
        }
    );

    // Valid groups, cells, ranges, params, and channels
    for ok_line in [
        "g1@100",
        "gTop@100",
        "gTop.red@100",
        "f4.p3@green",
        "f4.p1..16@red",
        "f4.p3.red@100",
        "f4.beams@Warm_White",
        "f4.warm_white@100",
        "1@100",
        "1..512@50",
    ] {
        assert!(
            parse_command_line_with_state(ok_line, &mut st).is_ok(),
            "Expected CLI accept for `{}`",
            ok_line
        );
    }

    // Rejected CLI target must not corrupt `last_target`
    assert!(parse_command_line_with_state("f1", &mut st).unwrap().is_none());
    assert!(parse_command_line_with_state("f999@100", &mut st).is_err());
    assert_eq!(
        extract_cmd("@50", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["F1".into()]),
            value: AtValue::Level(50.0),
        }
    );

    // Stored cue loading remains lenient and leaves raw `commands` untouched
    let mut cue = Cue::new("Portable", vec![]);
    cue.commands = vec!["F1..10@50".into(), "grwega89@gy897".into()];
    cue.parse_raw_commands_with_id("qportable", &st);
    assert_eq!(cue.commands, vec!["F1..10@50", "grwega89@gy897"]);
    assert_eq!(cue.parsed_commands.len(), 2);
    assert_eq!(
        cue.parsed_commands[0].cmd,
        Command::At {
            target: Target::Fixtures((1..=10).map(|i| format!("F{}", i)).collect()),
            value: AtValue::Level(50.0),
        }
    );
}

#[test]
fn test_b042_parse_load_commands() {
    use crate::store::show::{LoadTarget, StoreKind};

    let mut st = ParserState::default();
    let parse_one = |line: &str, st: &mut ParserState| {
        parse_command_line_with_state(line, st)
            .unwrap_or_else(|e| panic!("Expected ok for `{}`: {}", line, e))
            .unwrap()
            .remove(0)
    };

    assert!(matches!(
        parse_one("load show", &mut st),
        SystemCommand::LoadStore { target: LoadTarget::Show, path: None }
    ));
    assert!(matches!(
        parse_one("LOAD SHOW myshow", &mut st),
        SystemCommand::LoadStore { target: LoadTarget::Show, path: Some(p) } if p == "myshow"
    ));
    assert!(matches!(
        parse_one(r#"load show "my shows/night 1.zip""#, &mut st),
        SystemCommand::LoadStore { target: LoadTarget::Show, path: Some(p) } if p == "my shows/night 1.zip"
    ));
    assert!(matches!(
        parse_one("load cues 'alt cues.json'", &mut st),
        SystemCommand::LoadStore { target: LoadTarget::Store(StoreKind::Cues), path: Some(p) } if p == "alt cues.json"
    ));
    assert!(matches!(
        parse_one(r#"load bindings "show.zip""#, &mut st),
        SystemCommand::LoadStore { target: LoadTarget::Store(StoreKind::Bindings), path: Some(p) } if p == "show.zip"
    ));

    for (name, expected) in [
        ("patch", StoreKind::Patch),
        ("effects", StoreKind::Effects),
        ("cues", StoreKind::Cues),
        ("cuelists", StoreKind::CueLists),
        ("presets", StoreKind::Presets),
        ("groups", StoreKind::Groups),
        ("layouts", StoreKind::Layouts),
        ("playbacks", StoreKind::Playbacks),
        ("executors", StoreKind::Executors),
        ("bindings", StoreKind::Bindings),
    ] {
        let line = format!("load {}", name);
        assert!(
            matches!(
                parse_one(&line, &mut st),
                SystemCommand::LoadStore { target: LoadTarget::Store(k), path: None } if k == expected
            ),
            "Failed for `{}`",
            line
        );
    }

    for bad in [
        "load",
        "load   ",
        "load unknown",
        "load cue_lists",
        "load layout",
        "load show a b",
        r#"load show "unclosed"#,
        r#"load show """#,
        r#"load show "ok" extra"#,
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected error for `{}`",
            bad
        );
    }
}

#[test]
fn test_virtual_group_all_and_stored_precedence() {
    use crate::engine::profile::OflProfile;
    use crate::store::group_store::Group;

    let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
    let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let fixtures = Arc::new(HashMap::from([
        ("F1".to_string(), Arc::new(Fixture::new("F1", 1, rgb, 0))),
        ("F4".to_string(), Arc::new(Fixture::new("F4", 21, bar, 0))),
    ]));

    let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state)
            .unwrap_or_else(|e| panic!("Unexpected error for `{}`: {}", line, e))
            .unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: crate::engine::command::CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            _ => panic!("Expected AddCue for `{}`", line),
        }
    };

    // 1. Without a stored "All" group, virtual gAll resolves canonically to "gAll"
    let gs = Arc::new(RwLock::new(GroupStore::default()));
    let mut st = ParserState::default();
    st.fixtures = Some(fixtures.clone());
    st.group_store = Some(gs.clone());
    st.set_fixture_cells(&fixtures);

    for line in ["gAll@red", "gall@50"] {
        assert!(matches!(
            extract_cmd(line, &mut st),
            Command::At { target: Target::Groups(ref g), .. } if g == &vec!["gAll".to_string()]
        ));
    }
    assert!(matches!(
        extract_cmd("gALL.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(ref inner, ref ps),
            ..
        } if **inner == Target::Groups(vec!["gAll".into()]) && ps == &vec!["Red".to_string()]
    ));
    assert!(parse_command_line_with_state("gAll.warm_white@100", &mut st).is_ok());
    assert!(parse_command_line_with_state("gAll.bogus@100", &mut st).is_err());
    assert!(matches!(
        &parse_command_line_with_state("sub gAll", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget {
            target: Target::Groups(g),
            ..
        } if g == &vec!["gAll".to_string()]
    ));

    // 2. Stored group named "All" containing only F1 overrides virtual gAll
    gs.write().unwrap().groups.insert(
        "g9".into(),
        Group {
            name: "All".into(),
            heads: vec!["F1".into()],
        },
    );
    assert!(matches!(
        extract_cmd("gAll@red", &mut st),
        Command::At { target: Target::Groups(ref g), .. } if g == &vec!["g9".to_string()]
    ));
    assert!(parse_command_line_with_state("gAll.red@100", &mut st).is_ok());
    assert!(
        parse_command_line_with_state("gAll.warm_white@100", &mut st).is_err(),
        "Stored group 'All' (F1 only) should override virtual gAll (F1 + F4)"
    );
}

#[test]
fn test_b047_parse_wave_shorthand_named_aliases_and_defaults() {
    use crate::engine::command::CueOrId;
    use crate::engine::fx::{MathOp, PhaseSpread, WaveDirection, WaveShape};
    use crate::settings::TimeUnit;

    let mut st = ParserState::default();
    st.default_time_unit = TimeUnit::Beats;
    let parse_spec = |line: &str, st: &mut ParserState| match parse_command_line_with_state(line, st)
        .unwrap_or_else(|e| panic!("Expected ok for `{}`: {}", line, e))
        .unwrap()
        .remove(0)
    {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => match cue.parsed_commands.into_iter().next().unwrap().cmd {
            Command::At {
                value: AtValue::Effect(spec),
                ..
            } => (spec, cue.commands[0].clone()),
            other => panic!("expected At::Effect, got {:?}", other),
        },
        other => panic!("expected AddCue, got {:?}", other),
    };

    // 1. Shape-first shorthand defaulting to Wave + op=Add
    let (spec, raw) = parse_spec("f1..4@fx(sine, 100, 4)", &mut st);
    assert_eq!(raw, "f1..4@fx(sine,100,4b)");
    assert_eq!(spec.op, MathOp::Add);
    assert_eq!(
        spec.effect,
        EffectFn::Wave {
            shape: WaveShape::Sine,
            height: ParamRef::Literal(100.0),
            time: EffectDuration::beats(4.0),
            width: ParamRef::Literal(100.0),
            phase: PhaseSpread::Percent(100.0),
            split: 1,
            mirror: false,
            group_by: 1,
            direction: WaveDirection::Forward,
            offset: 0.0,
            loops: None,
        }
    );

    // 2. Full named syntax + aliases (`wave`, `tri`/`linear`/`step`, negative h/ph, w>100, mirror, offset, once)
    let (spec2, raw2) = parse_spec(
        "f1..16@fx(wave,bell,h=-50%,t=1:4b,w=200%,ph=-100%,op=mul,into=2,mirror,by=2,bounce,offset=1:2b,once,ease=width)",
        &mut st,
    );
    assert!(raw2.contains("t=1:4b"));
    assert_eq!(spec2.op, MathOp::Multiply);
    assert_eq!(spec2.ease_param.as_deref(), Some("width"));
    assert_eq!(
        spec2.effect,
        EffectFn::Wave {
            shape: WaveShape::Bell,
            height: ParamRef::Literal(-50.0),
            time: EffectDuration::beats(0.25),
            width: ParamRef::Literal(200.0),
            phase: PhaseSpread::Percent(-100.0),
            split: 2,
            mirror: true,
            group_by: 2,
            direction: WaveDirection::Bounce,
            offset: 0.5,
            loops: Some(1),
        }
    );

    // 3. Shape aliases (`tri`, `linear`, `step`) + loop=0/inf/3 + inline h ease + nested sub-effect
    let (s_tri, _) = parse_spec("f1@fx(tri, 50, 2b, loop=3, alternate)", &mut st);
    assert!(matches!(s_tri.effect, EffectFn::Wave { shape: WaveShape::Triangle, loops: Some(3), direction: WaveDirection::Alternate, .. }));
    let (s_lin, _) = parse_spec("f1@fx(linear, 50, 2b, loop=0)", &mut st);
    assert!(matches!(s_lin.effect, EffectFn::Wave { shape: WaveShape::RampUp, loops: None, .. }));
    let (s_step, _) = parse_spec("f1@fx(step, 50, 2b, loop=inf, ph=random, op=abs)", &mut st);
    assert_eq!(s_step.op, MathOp::Replace);
    assert!(matches!(s_step.effect, EffectFn::Wave { shape: WaveShape::Square, phase: PhaseSpread::Random, loops: None, .. }));

    // 4. Inline easing & nested fx
    let (s_inline, raw_inline) = parse_spec("f1@fx(bell, h=100%/2, t=4)", &mut st);
    assert_eq!(raw_inline, "f1@fx(bell,h=100%/2b,t=4b)");
    assert!(matches!(s_inline.effect, EffectFn::Wave { height: ParamRef::SubEffect(0), .. }));

    // 5. Legacy `rnd` / `rnd0` accepts `offset=`
    let (s_rnd, _) = parse_spec("f1@fx(rnd, 0, 100, 2b, offset=1:2b)", &mut st);
    assert!(matches!(s_rnd.effect, EffectFn::Random { beat_offset, .. } if (beat_offset - 0.5).abs() < 1e-5));

    // 6. `mirror=on` / `mirror=off`
    let (s_mirror_on, _) = parse_spec("f1..4@fx(sine, 100, 2b, into=2, mirror=on)", &mut st);
    assert!(matches!(s_mirror_on.effect, EffectFn::Wave { mirror: true, .. }));
    let (s_mirror_off, _) = parse_spec("f1..4@fx(sine, 100, 2b, into=2, mirror=off)", &mut st);
    assert!(matches!(s_mirror_off.effect, EffectFn::Wave { mirror: false, .. }));

    // 7. Case-insensitive `fx(` / `FX(` / `Fx(`
    let (s_upper_fx, raw_upper_fx) = parse_spec("f1..4@FX(bell)", &mut st);
    assert_eq!(raw_upper_fx, "f1..4@fx(bell)");
    assert!(matches!(s_upper_fx.effect, EffectFn::Wave { shape: WaveShape::Bell, .. }));
    let (s_nested_fx, raw_nested_fx) = parse_spec("f1@FX(bell, h=Fx(sine, 50, 2))", &mut st);
    assert_eq!(raw_nested_fx, "f1@fx(bell,h=fx(sine,50,2b))");
    assert!(matches!(s_nested_fx.effect, EffectFn::Wave { shape: WaveShape::Bell, height: ParamRef::SubEffect(0), .. }));
}

#[test]
fn test_b047_parse_fx_control_and_multipliers() {
    use crate::engine::command::{CueOrId, FxControl, FxParamPatch, FxPatchValue};
    use crate::engine::fx::{MathOp, WaveDirection, WaveShape};
    use crate::settings::TimeUnit;

    let mut st = ParserState::default();
    st.default_time_unit = TimeUnit::Beats;
    let parse_ctrl = |line: &str, st: &mut ParserState| match parse_command_line_with_state(line, st)
        .unwrap_or_else(|e| panic!("Expected ok for `{}`: {}", line, e))
        .unwrap()
        .remove(0)
    {
        SystemCommand::AddCue {
            cue: CueOrId::Cue(cue),
            ..
        } => match cue.parsed_commands.into_iter().next().unwrap().cmd {
            Command::FxControl { control, .. } => (control, cue.commands[0].clone()),
            other => panic!("expected FxControl, got {:?}", other),
        },
        other => panic!("expected AddCue, got {:?}", other),
    };

    assert_eq!(parse_ctrl("f1..4@fx(pause)", &mut st).0, FxControl::Pause);
    assert_eq!(parse_ctrl("f1..4@fx(resume)", &mut st).0, FxControl::Resume);
    assert_eq!(parse_ctrl("f1..4@fx(unpause)", &mut st).0, FxControl::Resume);
    assert_eq!(parse_ctrl("f1..4@fx(reverse)", &mut st).0, FxControl::Reverse);
    assert_eq!(
        parse_ctrl("f1..4@fx(backward)", &mut st).0,
        FxControl::SetDirection(WaveDirection::Backward)
    );

    let (ctrl, raw) = parse_ctrl("f1..4@fx(t=2x, h=0.5x)", &mut st);
    assert_eq!(raw, "f1..4@fx(t=2x,h=0.5x)");
    assert_eq!(
        ctrl,
        FxControl::Mutate(vec![
            FxParamPatch::Time(FxPatchValue::Multiply(2.0)),
            FxParamPatch::Height(FxPatchValue::Multiply(0.5)),
        ])
    );

    let (ctrl2, _) = parse_ctrl(
        "f1..16@fx(h=-1x, w=150%, ph=2x, into=2, mirror, by=4, shape=bell, op=mul, loop=0)",
        &mut st,
    );
    assert_eq!(
        ctrl2,
        FxControl::Mutate(vec![
            FxParamPatch::Height(FxPatchValue::Multiply(-1.0)),
            FxParamPatch::Width(FxPatchValue::Absolute(150.0)),
            FxParamPatch::Phase(FxPatchValue::Multiply(2.0)),
            FxParamPatch::Split(2),
            FxParamPatch::Mirror(true),
            FxParamPatch::GroupBy(4),
            FxParamPatch::Shape(WaveShape::Bell),
            FxParamPatch::Op(MathOp::Multiply),
            FxParamPatch::Loops(None),
        ])
    );

    assert_eq!(
        parse_ctrl("f1..16@fx(mirror=on)", &mut st).0,
        FxControl::Mutate(vec![FxParamPatch::Mirror(true)])
    );
    assert_eq!(
        parse_ctrl("f1..16@fx(mirror=off)", &mut st).0,
        FxControl::Mutate(vec![FxParamPatch::Mirror(false)])
    );

    // Case-insensitive `Fx(` / `fX(`
    let (ctrl_mirror_ci, raw_mirror_ci) = parse_ctrl("f1..4@Fx(mirror)", &mut st);
    assert_eq!(raw_mirror_ci, "f1..4@fx(mirror)");
    assert_eq!(ctrl_mirror_ci, FxControl::Mutate(vec![FxParamPatch::Mirror(true)]));
    let (ctrl_time_ci, raw_time_ci) = parse_ctrl("f1..4@fX(t=1s)", &mut st);
    assert_eq!(raw_time_ci, "f1..4@fx(t=1s)");
    assert_eq!(
        ctrl_time_ci,
        FxControl::Mutate(vec![FxParamPatch::Time(FxPatchValue::Absolute(
            EffectDuration::seconds(1.0)
        ))])
    );

    // Reject invalid inputs
    for bad in [
        "f1@fx()",
        "f1@fx(into=0)",
        "f1@fx(by=0)",
        "f1@fx(bogus=1)",
        "f1@fx(sine, into=0)",
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected error for `{}`",
            bad
        );
    }
}

#[test]
fn test_b047_format_cli_round_trip_wave_and_fx_control() {
    let mut state = ParserState::default();
    let mut resolver = |p: &str, n: &str| format!("{}{}", p, n);

    for input in [
        "f1..4@fx(sine,h=100%,t=4b)",
        "f1..16@fx(bell,h=-50%,t=0.25b,w=200%,ph=-100%,op=mul,into=2,mirror,by=2,bounce,offset=0.5b,once)",
        "f1@fx(bell,h=100%/2s,t=4b,ph=random,loop=3)",
        "f1..4@fx(pause)",
        "f1..4@fx(resume)",
        "f1..4@fx(reverse)",
        "f1..4@fx(backward)",
        "f1..4@fx(t=2x,h=0.5x)",
        "f1..4@fx(w=75%)",
    ] {
        let cmds = parse_command(input, &mut state, &mut resolver).unwrap().unwrap();
        let formatted = cmds[0].format_cli();
        let reparsed = parse_command(&formatted, &mut state, &mut resolver).unwrap().unwrap();
        assert_eq!(reparsed, cmds, "Round-trip mismatch for `{}` -> `{}`", input, formatted);
    }
}

#[test]
fn test_b054_parse_midi_commands() {
    use crate::engine::command::MidiCommand;

    let mut st = ParserState::default();
    let parse_one = |line: &str, st: &mut ParserState| {
        parse_command_line_with_state(line, st)
            .unwrap_or_else(|e| panic!("Expected ok for `{}`: {}", line, e))
            .unwrap()
            .remove(0)
    };

    assert_eq!(parse_one("midi list", &mut st), SystemCommand::Midi(MidiCommand::List));
    assert_eq!(parse_one("MIDI STATUS", &mut st), SystemCommand::Midi(MidiCommand::Status));
    assert_eq!(
        parse_one("midi connect mc707", &mut st),
        SystemCommand::Midi(MidiCommand::Connect { id: "mc707".into() })
    );
    assert_eq!(
        parse_one("midi disconnect all", &mut st),
        SystemCommand::Midi(MidiCommand::Disconnect { id: "all".into() })
    );
    assert_eq!(
        parse_one("midi surface mc707 busking", &mut st),
        SystemCommand::Midi(MidiCommand::SetSurface {
            id: "mc707".into(),
            surface: "busking".into(),
        })
    );

    for bad in [
        "midi",
        "midi list extra",
        "midi status extra",
        "midi connect",
        "midi connect a b",
        "midi disconnect",
        "midi surface mc707",
        "midi surface mc707 a b",
        "midi bogus",
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected error for `{}`",
            bad
        );
    }
}
