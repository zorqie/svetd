use super::*;
use crate::engine::command::{
    AtValue, ChannelValue, Command, Hold, TimedCommand, TimingSpec,
};
use crate::engine::fx::{Easing, EffectDuration, EffectFn, ParamRef};
use crate::engine::target::ChannelList;
use crate::store::cue_store::Cue;

fn parse_one(s: &str) -> Result<TimedCommand, String> {
    let mut state = ParserState::default();
    let mut resolver = |_p: &str, n: &str| n.to_string();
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
    let mut resolver = |_p: &str, n: &str| n.to_string();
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
            target: Target::Fixtures(vec!["1".into()]),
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
            target: Target::Fixtures(vec!["1".into(), "2".into()]),
            value: AtValue::Preset("Red".into()),
        }
    );

    // CP4: f1@orange -> Preset("orange")
    let tc = parse_one("f1@orange").unwrap();
    assert_eq!(
        tc.cmd,
        Command::At {
            target: Target::Fixtures(vec!["1".into()]),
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
            target: Target::Fixtures(vec!["2".into()]),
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
                Box::new(Target::Fixtures(vec!["1".into()])),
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
        } if cue == "1" && timing.ease_out == Some(EffectDuration::seconds(3.0))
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
    assert!(matches!(&cmds[0], SystemCommand::NextCueList { list, .. } if list == "1"));

    let cmds = parse_command_line_with_state("prev s1", &mut st).unwrap().unwrap();
    assert!(matches!(&cmds[0], SystemCommand::PrevCueList { list, .. } if list == "1"));

    let cmds = parse_command_line_with_state("pause s3", &mut st).unwrap().unwrap();
    assert!(matches!(&cmds[0], SystemCommand::PauseCueList { list } if list == "3"));
    assert!(parse_command_line_with_state("pause s3/2s", &mut st).is_err());

    // B030: `sub q11` is rejected inside persisted cue commands
    let mut st_b030 = ParserState::default();
    let mut id_resolver = |_p: &str, n: &str| n.to_string();
    assert!(parse_command("sub q11", &mut st_b030, &mut id_resolver).is_err());

    // B031: `sub <target>[/[hold]/out][?]`
    assert!(matches!(
        &parse_command_line_with_state("sub f5", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, timing }
            if workspace == "pgm"
            && *target == Target::Fixtures(vec!["5".into()])
            && timing.is_empty()
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub f1..4/2s", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, timing }
            if workspace == "pgm"
            && *target == Target::Fixtures(vec!["1".into(), "2".into(), "3".into(), "4".into()])
            && timing.ease_out == Some(EffectDuration::seconds(2.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub f3.red/1s/2s", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, timing }
            if workspace == "pgm"
            && *target == Target::WithParameters(
                Box::new(Target::Fixtures(vec!["3".into()])),
                vec!["Red".into()]
            )
            && timing.hold == Some(Hold::For(EffectDuration::seconds(1.0)))
            && timing.ease_out == Some(EffectDuration::seconds(2.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub g1", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, .. }
            if workspace == "pgm" && *target == Target::Groups(vec![crate::engine::target::GroupSelector::simple("1")])
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub 1..4", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, .. }
            if workspace == "pgm" && *target == Target::Channels(ChannelList(vec![1, 2, 3, 4]))
    ));
    assert!(matches!(
        &parse_command_line_with_state("sub f5?", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget { workspace, target, .. }
            if workspace == "blind" && *target == Target::Fixtures(vec!["5".into()])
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
    assert_eq!(follow_cue.commands, vec!["f1@50".to_string()]);
    assert!(matches!(
        &follow_cue.parsed_commands[0].cmd,
        Command::At { target: Target::Fixtures(f), value: AtValue::Level(v) }
            if f == &vec!["1".to_string()] && (*v - 50.0).abs() < 1e-4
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
    assert_eq!(dot_cue.commands, vec!["f1.blue@100/2s".to_string()]);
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
    assert_eq!(mixed_cue.commands, vec!["1,f2@50".to_string()]);
    let mut reloaded_mixed = Cue::new("reloaded_mixed", vec![]);
    reloaded_mixed.commands = mixed_cue.commands.clone();
    reloaded_mixed.parse_raw_commands_with_id("reloaded_mixed", &st_sel);
    assert_eq!(reloaded_mixed.parsed_commands, mixed_cue.parsed_commands);

    // 3. New Phase 2 system commands & removed "top blind"
    let mut st_sys = ParserState::default();
    assert!(matches!(
        &parse_command_line_with_state("pause s3", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::PauseCueList { list } if list == "3"
    ));
    assert!(matches!(
        &parse_command_line_with_state("next s3/1:2b", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::NextCueList { list, timing }
            if list == "3" && timing.ease_in == Some(EffectDuration::beats(0.5))
    ));
    assert!(matches!(
        &parse_command_line_with_state("prev s3/1s/2s/3s/4s", &mut st_sys).unwrap().unwrap()[0],
        SystemCommand::PrevCueList { list, timing }
            if list == "3" && timing.ease_out == Some(EffectDuration::seconds(4.0))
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
    assert!(load_state.saved_effects.contains_key("3"));
    let cues = CueStore::load_from_file("config/show/cues.json", &load_state);
    assert!(!cues.cues.is_empty());
    let cue_lists = CueListStore::load_from_file("config/show/cuelists.json").unwrap();
    assert!(!cue_lists.lists.is_empty());
    let presets = PresetStore::load_from_file("config/show/presets.json");
    assert!(presets.get("Locate").is_some());
    let execs = ExecutorStore::load_from_file("config/show/executors.json");
    assert!(execs.executors.contains_key("1"));
}

#[test]
fn test_b036_cell_cell_range_and_cell_group_parsing() {
    use crate::engine::profile::OflProfile;

    let profile = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let f4 = Arc::new(Fixture::new("Pixel Bar", 1, profile, 0));
    let fixtures = HashMap::from([("4".to_string(), f4)]);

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
            target: Target::Fixtures(vec!["4.P3".into()]),
            value: AtValue::Preset("green".into()),
        }
    );

    // Cell range expansion + format_cli round trip
    let expected_p1_16: Vec<String> = (1..=16).map(|i| format!("4.P{}", i)).collect();
    let p_range = extract_cmd("f4.p1..16@red", &mut st);
    assert_eq!(
        p_range,
        Command::At {
            target: Target::Fixtures(expected_p1_16.clone()),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(TimedCommand::untimed(p_range).format_cli(), "f4.P1..16@red");

    // Cell group stays unexpanded (for sequential chase spread in processor)
    match extract_cmd("f4.rgb@fx(tri,h=100%,t=1s,op=abs)", &mut st) {
        Command::At {
            target,
            value: AtValue::Effect(_),
        } => assert_eq!(target, Target::Fixtures(vec!["4.RGB".into()])),
        other => panic!("Unexpected: {:?}", other),
    }

    // Single cell + explicit param
    assert_eq!(
        extract_cmd("f4.p3.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["4.P3".into()])),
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
        "f4.P1..16.Red@100"
    );

    // Non-cell params on parent keep working unchanged
    assert_eq!(
        extract_cmd("f4.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["4".into()])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );
    assert_eq!(
        extract_cmd("f4.red.green@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Fixtures(vec!["4".into()])),
                vec!["Red".into(), "Green".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );

    // Beams cell group and Beam_1..12 range
    assert_eq!(
        extract_cmd("f4.beams@Warm_White", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["4.Beams".into()]),
            value: AtValue::Preset("Warm_White".into()),
        }
    );
    let expected_beams: Vec<String> = (1..=12).map(|i| format!("4.Beam_{}", i)).collect();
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
        "f4.Beam_1..12@100"
    );

    // Invalid cell range fails to parse
    assert!(parse_command_line_with_state("f4.p1..99@red", &mut st).is_err());

    // `sub f4.p3` resolves target to 4.P3
    let sub_cmds = parse_command_line_with_state("sub f4.p3", &mut st)
        .unwrap()
        .unwrap();
    assert!(matches!(
        &sub_cmds[0],
        SystemCommand::RemoveTarget {
            target: Target::Fixtures(fxs),
            ..
        } if fxs == &vec!["4.P3".to_string()]
    ));
}

#[test]
fn test_g30_cli_target_validation_and_lenient_cues() {
    use crate::engine::profile::OflProfile;
    use crate::store::group_store::Group;

    let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
    let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let fixtures = Arc::new(HashMap::from([
        ("1".to_string(), Arc::new(Fixture::new("Par 1", 1, rgb.clone(), 0))),
        ("2".to_string(), Arc::new(Fixture::new("Par 2", 4, rgb, 0))),
        ("4".to_string(), Arc::new(Fixture::new("Pixel Bar", 21, bar, 0))),
    ]));

    let mut gs = GroupStore::default();
    gs.groups.insert(
        "1".into(),
        Group {
            name: "Top".into(),
            fixtures: vec!["1".into(), "2".into()],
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
            target: Target::Fixtures(vec!["1".into()]),
            value: AtValue::Preset("gy897".into()),
        }
    );

    // Fixture range with gap filters to patched fixtures
    assert_eq!(
        extract_cmd("f1..4@50", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["1".into(), "2".into(), "4".into()]),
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
            target: Target::Fixtures(vec!["1".into()]),
            value: AtValue::Level(50.0),
        }
    );

    // Stored cue loading remains lenient and leaves raw `commands` untouched
    let mut cue = Cue::new("Portable", vec![]);
    cue.commands = vec!["f1..10@50".into(), "grwega89@gy897".into()];
    cue.parse_raw_commands_with_id("portable", &st);
    assert_eq!(cue.commands, vec!["f1..10@50", "grwega89@gy897"]);
    assert_eq!(cue.parsed_commands.len(), 2);
    assert_eq!(
        cue.parsed_commands[0].cmd,
        Command::At {
            target: Target::Fixtures((1..=10).map(|i| i.to_string()).collect()),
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
        ("1".to_string(), Arc::new(Fixture::new("Par 1", 1, rgb, 0))),
        ("4".to_string(), Arc::new(Fixture::new("Pixel Bar", 21, bar, 0))),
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
            Command::At { target: Target::Groups(ref g), .. }
                if g == &vec![crate::engine::target::GroupSelector::simple("gAll")]
        ));
    }
    assert!(matches!(
        extract_cmd("gALL.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(ref inner, ref ps),
            ..
        } if **inner == Target::Groups(vec![crate::engine::target::GroupSelector::simple("gAll")])
            && ps == &vec!["Red".to_string()]
    ));
    assert!(parse_command_line_with_state("gAll.warm_white@100", &mut st).is_ok());
    assert!(parse_command_line_with_state("gAll.bogus@100", &mut st).is_err());
    assert!(matches!(
        &parse_command_line_with_state("sub gAll", &mut st).unwrap().unwrap()[0],
        SystemCommand::RemoveTarget {
            target: Target::Groups(g),
            ..
        } if g == &vec![crate::engine::target::GroupSelector::simple("gAll")]
    ));

    // 2. Stored group named "All" containing only 1 overrides virtual gAll
    gs.write().unwrap().groups.insert(
        "9".into(),
        Group {
            name: "All".into(),
            fixtures: vec!["1".into()],
        },
    );
    assert!(matches!(
        extract_cmd("gAll@red", &mut st),
        Command::At { target: Target::Groups(ref g), .. }
            if g == &vec![crate::engine::target::GroupSelector::simple("9")]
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
    let mut resolver = |_p: &str, n: &str| n.to_string();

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



#[test]
fn test_b064_sigils_numeric_ids_quoted_names_and_decimal_cues() {
    use crate::engine::command::CueOrId;
    use crate::engine::profile::OflProfile;
    use crate::settings::TimeUnit;
    use crate::store::cue_list_store::{CueList, CueListStore};
    use crate::store::cue_store::CueStore;
    use crate::store::effect_store::EffectStore;
    use crate::store::group_store::Group;

    let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
    let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let fixtures = Arc::new(HashMap::from([
        ("1".to_string(), Arc::new(Fixture::new("Par 1", 1, rgb.clone(), 0))),
        // Intentionally named "1" to verify ID lookup always beats name lookup
        ("2".to_string(), Arc::new(Fixture::new("1", 4, rgb, 0))),
        ("301".to_string(), Arc::new(Fixture::new("Pix Bar", 21, bar, 0))),
    ]));

    let mut gs = GroupStore::default();
    gs.groups.insert(
        "1".into(),
        Group {
            name: "Left-Right".into(),
            fixtures: vec!["1".into(), "301".into()],
        },
    );
    let mut cs = CueStore::new();
    cs.cues.insert("1".into(), Cue::new("Slow Fade", vec![]));
    cs.cues.insert("2".into(), Cue::new("A/B", vec![]));
    cs.cues.insert("10.5".into(), Cue::new("Halfway", vec![]));
    let mut cls = CueListStore::default();
    cls.lists.insert(
        "2".into(),
        CueList {
            name: "Simple red-green".into(),
            priority: 50,
            release_on_advance: true,
            loop_list: true,
            ease_in: None,
            ease_out: None,
            override_times: false,
            cues: vec![],
        },
    );
    let effects = EffectStore::load_from_file("config/show/effects.json", TimeUnit::Seconds);
    let saved_effects = effects.parsed_specs();
    let effect_store = Arc::new(RwLock::new(effects));

    let mut st = ParserState {
        fixtures: Some(fixtures.clone()),
        group_store: Some(Arc::new(RwLock::new(gs))),
        cue_store: Some(Arc::new(RwLock::new(cs))),
        cuelist_store: Some(Arc::new(RwLock::new(cls))),
        effect_store: Some(effect_store),
        saved_effects,
        ..Default::default()
    };
    st.set_fixture_cells(&fixtures);

    let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state)
            .unwrap_or_else(|e| panic!("Unexpected error for `{}`: {}", line, e))
            .unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            _ => panic!("Expected AddCue for `{}`", line),
        }
    };

    // ID beats name ("f1" must hit fixture "1", not fixture "2" named "1")
    assert_eq!(
        extract_cmd("f1@full", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["1".into()]),
            value: AtValue::Level(255.0),
        }
    );

    // Underscore <-> space matching + quoted fixture & cell range names
    assert_eq!(
        extract_cmd("fPar_1@50", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["1".into()]),
            value: AtValue::Level(50.0),
        }
    );
    assert_eq!(
        extract_cmd("f'Par 1'@50", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["1".into()]),
            value: AtValue::Level(50.0),
        }
    );
    assert_eq!(
        extract_cmd(r#"f"Pix Bar".P1..4@red"#, &mut st),
        Command::At {
            target: Target::Fixtures(vec![
                "301.P1".into(),
                "301.P2".into(),
                "301.P3".into(),
                "301.P4".into(),
            ]),
            value: AtValue::Preset("red".into()),
        }
    );

    // Quoted group name containing '-'
    assert_eq!(
        extract_cmd("g'Left-Right'@center", &mut st),
        Command::At {
            target: Target::Groups(vec![crate::engine::target::GroupSelector::simple("1")]),
            value: AtValue::Preset("center".into()),
        }
    );

    // Quoted cue names (with space and '/') & decimal cue IDs
    assert!(matches!(
        &parse_command_line_with_state("go q'Slow Fade'/2s", &mut st).unwrap().unwrap()[0],
        SystemCommand::AddCue {
            workspace,
            cue: CueOrId::Id(id),
            timing,
            ..
        } if workspace == "live" && id == "1" && timing.ease_in == Some(EffectDuration::seconds(2.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state(r#"go q"A/B"/1s"#, &mut st).unwrap().unwrap()[0],
        SystemCommand::AddCue {
            workspace,
            cue: CueOrId::Id(id),
            timing,
            ..
        } if workspace == "live" && id == "2" && timing.ease_in == Some(EffectDuration::seconds(1.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("go q10.5", &mut st).unwrap().unwrap()[0],
        SystemCommand::AddCue {
            cue: CueOrId::Id(id),
            ..
        } if id == "10.5"
    ));
    assert!(matches!(
        &parse_command_line_with_state("add q10.5", &mut st).unwrap().unwrap()[0],
        SystemCommand::AddCue {
            workspace,
            cue: CueOrId::Id(id),
            ..
        } if workspace == "pgm" && id == "10.5"
    ));

    // Cue list quoted name and underscore matching
    assert!(matches!(
        &parse_command_line_with_state(r#"go s"Simple red-green"/2s"#, &mut st).unwrap().unwrap()[0],
        SystemCommand::StartCueList { list, timing, .. }
            if list == "2" && timing.ease_in == Some(EffectDuration::seconds(2.0))
    ));
    assert!(matches!(
        &parse_command_line_with_state("next s2", &mut st).unwrap().unwrap()[0],
        SystemCommand::NextCueList { list, .. } if list == "2"
    ));
    assert!(matches!(
        &parse_command_line_with_state("prev s2", &mut st).unwrap().unwrap()[0],
        SystemCommand::PrevCueList { list, .. } if list == "2"
    ));
    assert!(matches!(
        &parse_command_line_with_state("pause s2", &mut st).unwrap().unwrap()[0],
        SystemCommand::PauseCueList { list } if list == "2"
    ));
    assert!(matches!(
        &parse_command_line_with_state("stop s2/1s", &mut st).unwrap().unwrap()[0],
        SystemCommand::StopCueList { list, timing, .. }
            if list == "2" && timing.ease_out == Some(EffectDuration::seconds(1.0))
    ));

    // Saved effects by ID, underscore name, and quoted name
    for fx_line in ["f1@fx3", "f1@fxCycle_slow", "f1@fx'Cycle slow'"] {
        assert!(
            matches!(
                extract_cmd(fx_line, &mut st),
                Command::At { value: AtValue::Effect(_), .. }
            ),
            "Expected Effect for `{}`",
            fx_line
        );
    }
    // Unquoted unknown @fx... falls through to Preset; quoted unknown/malformed errors
    assert_eq!(
        extract_cmd("f1@fxunknown", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["1".into()]),
            value: AtValue::Preset("fxunknown".into()),
        }
    );
    assert!(parse_command_line_with_state("f1@fx'missing'", &mut st).is_err());
    assert!(parse_command_line_with_state("f1@fx'unclosed", &mut st).is_err());

    // save with decimal cue id + invalid save ids
    assert!(matches!(
        &parse_command_line_with_state("save q10.5=Halfway", &mut st).unwrap().unwrap()[0],
        SystemCommand::SaveProgrammer { id: Some(id), name } if id == "10.5" && name == "Halfway"
    ));
    for bad in [
        "go qLeft-right",
        "save q0=Bad",
        "save qabc=Bad",
        "save q'1'=Bad",
        "go 1",
        "next 2",
        "prev 2",
        "pause 2",
        "stop 2",
        "go q'unclosed",
        "go q''",
        "f'Par 1'extra@50",
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected error for `{}`",
            bad
        );
    }
}

#[test]
fn test_b066_step_and_offset_ranges_and_groups() {
    use crate::engine::command::CueOrId;
    use crate::engine::profile::OflProfile;
    use crate::engine::target::GroupSelector;
    use crate::store::group_store::Group;

    // 1. Lenient fixture, cell, channel, and group step+offset
    let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let f4 = Arc::new(Fixture::new("Bar", 1, bar.clone(), 0));
    let mut lenient = ParserState::default();
    lenient.set_fixture_cells(&HashMap::from([("4".to_string(), f4.clone())]));

    assert_eq!(
        parse_many("f1..10*2@50", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Fixtures(vec!["1".into(), "3".into(), "5".into(), "7".into(), "9".into()]),
            value: AtValue::Level(50.0),
        }
    );
    assert_eq!(
        parse_many("f1..10*2+1@50", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Fixtures(vec!["2".into(), "4".into(), "6".into(), "8".into(), "10".into()]),
            value: AtValue::Level(50.0),
        }
    );
    assert_eq!(
        parse_many("f4.p1..16*2@red", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Fixtures(
                (1..=16).step_by(2).map(|i| format!("4.P{}", i)).collect(),
            ),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(
        parse_many("f4.p1..16*2+1@red", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Fixtures(
                (1..=16).skip(1).step_by(2).map(|i| format!("4.P{}", i)).collect(),
            ),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(
        parse_many("1..10*2@255", &mut lenient).unwrap()[0].cmd,
        Command::Channel {
            channels: ChannelList(vec![1, 3, 5, 7, 9]),
            value: ChannelValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("1..10*2+1@255", &mut lenient).unwrap()[0].cmd,
        Command::Channel {
            channels: ChannelList(vec![2, 4, 6, 8, 10]),
            value: ChannelValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("g1*2@red", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![GroupSelector::with_step("1", 2, 0)]),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(
        parse_many("g1*2+1@blue", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![GroupSelector::with_step("1", 2, 1)]),
            value: AtValue::Preset("blue".into()),
        }
    );
    // g1*1 normalizes to simple("1")
    assert_eq!(
        parse_many("g1*1@red", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![GroupSelector::simple("1")]),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(
        parse_many("gAll*3@red", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![GroupSelector::with_step("gAll", 3, 0)]),
            value: AtValue::Preset("red".into()),
        }
    );
    assert_eq!(
        parse_many("g1*2.red@100", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Groups(vec![GroupSelector::with_step("1", 2, 0)])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );

    // 2. Strict mode: patch-gap filtering, empty match, quoted group name, dot-param honors step+offset
    let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
    let sw = Arc::new(OflProfile::load("config/profiles/stage_wash_7x12w.json").unwrap());
    let fixtures = Arc::new(HashMap::from([
        ("1".to_string(), Arc::new(Fixture::new("RGB 1", 1, rgb.clone(), 0))),
        ("2".to_string(), Arc::new(Fixture::new("Mover 2", 4, sw, 1))),
        ("4".to_string(), f4),
        ("5".to_string(), Arc::new(Fixture::new("RGB 5", 100, rgb, 0))),
    ]));
    let mut gs = GroupStore::default();
    gs.groups.insert(
        "1".into(),
        Group {
            name: "Left-Right".into(),
            fixtures: vec!["1".into(), "2".into()],
        },
    );
    let mut st = ParserState {
        fixtures: Some(fixtures.clone()),
        group_store: Some(Arc::new(RwLock::new(gs))),
        ..Default::default()
    };
    st.set_fixture_cells(&fixtures);

    let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state)
            .unwrap_or_else(|e| panic!("Unexpected error for `{}`: {}", line, e))
            .unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            _ => panic!("Expected AddCue for `{}`", line),
        }
    };

    // f1..5*2 -> [1, 3, 5], filtered to patched [1, 5]
    assert_eq!(
        extract_cmd("f1..5*2@50", &mut st),
        Command::At {
            target: Target::Fixtures(vec!["1".into(), "5".into()]),
            value: AtValue::Level(50.0),
        }
    );
    // Quoted group name + step + offset
    assert_eq!(
        extract_cmd("g'Left-Right'*2+1@full", &mut st),
        Command::At {
            target: Target::Groups(vec![GroupSelector::with_step("1", 2, 1)]),
            value: AtValue::Level(255.0),
        }
    );
    // Dot-param validation honors step+offset: g1=[1(RGB), 2(Mover)]
    assert!(parse_command_line_with_state("g1*2.pan@50", &mut st).is_err());
    assert!(parse_command_line_with_state("g1*2+1.pan@50", &mut st).is_ok());

    // Invalid forms
    for bad in [
        "f1*2@50",
        "f1..10*0@50",
        "f1..10*2+abc@50",
        "f4.p1..16*0@red",
        "f4.p1..99*2@red",
        "g1*0@red",
        "g1*2*3@red",
        "g1+1@red",
        "1..10*0@50",
        "1..4*2+10@50",
        "f1..4*2+10@50",
        "f2..4*2+1@50", // selects [3], not patched in strict mode
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected error for `{}`",
            bad
        );
    }
}

#[test]
fn test_b067_group_exclusions_parsing_and_validation() {
    use crate::engine::command::CueOrId;
    use crate::engine::profile::OflProfile;
    use crate::engine::target::{GroupExclusion, GroupSelector};
    use crate::store::group_store::Group;

    let bar = Arc::new(OflProfile::load("config/profiles/3in1_pixel_bar.json").unwrap());
    let rgb = Arc::new(OflProfile::load("config/profiles/generic_rgb.json").unwrap());
    let sw = Arc::new(OflProfile::load("config/profiles/stage_wash_7x12w.json").unwrap());
    let f4 = Arc::new(Fixture::new("Bar", 21, bar, 0));

    let mut lenient = ParserState::default();
    lenient.set_fixture_cells(&HashMap::from([("4".to_string(), f4.clone())]));

    let g_sel = |id: &str, step: Option<usize>, offset: usize, exclude: Vec<GroupExclusion>| {
        GroupSelector {
            id: id.into(),
            step,
            offset,
            exclude,
        }
    };

    assert_eq!(
        parse_many("g1-f2-f4@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![g_sel(
                "1",
                None,
                0,
                vec![
                    GroupExclusion::Fixture("2".into()),
                    GroupExclusion::Fixture("4".into()),
                ],
            )]),
            value: AtValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("g1-f2..4@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![g_sel(
                "1",
                None,
                0,
                vec![
                    GroupExclusion::Fixture("2".into()),
                    GroupExclusion::Fixture("3".into()),
                    GroupExclusion::Fixture("4".into()),
                ],
            )]),
            value: AtValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("g1-f2..10*2@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![g_sel(
                "1",
                None,
                0,
                [2, 4, 6, 8, 10]
                    .into_iter()
                    .map(|i| GroupExclusion::Fixture(i.to_string()))
                    .collect(),
            )]),
            value: AtValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("g1-g2@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![g_sel("1", None, 0, vec![GroupExclusion::Group("2".into())])]),
            value: AtValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("gAll-f13..15-f201@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![g_sel(
                "gAll",
                None,
                0,
                vec![
                    GroupExclusion::Fixture("13".into()),
                    GroupExclusion::Fixture("14".into()),
                    GroupExclusion::Fixture("15".into()),
                    GroupExclusion::Fixture("201".into()),
                ],
            )]),
            value: AtValue::Level(255.0),
        }
    );
    assert_eq!(
        parse_many("g1-f2.red@100", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Groups(vec![g_sel(
                    "1",
                    None,
                    0,
                    vec![GroupExclusion::Fixture("2".into())],
                )])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );
    assert_eq!(
        parse_many("g1-f4.p1..4.red@100", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Groups(vec![g_sel(
                    "1",
                    None,
                    0,
                    (1..=4)
                        .map(|i| GroupExclusion::Fixture(format!("4.P{}", i)))
                        .collect(),
                )])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );
    assert_eq!(
        parse_many("g1-f4.p3-f2.red@100", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Groups(vec![g_sel(
                    "1",
                    None,
                    0,
                    vec![
                        GroupExclusion::Fixture("4.P3".into()),
                        GroupExclusion::Fixture("2".into()),
                    ],
                )])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );
    // Comma precedence: g1-f2,f4@full -> Mixed(Fixtures(["4"]), Groups([g1-f2]))
    assert_eq!(
        parse_many("g1-f2,f4@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Mixed(vec![
                Target::Fixtures(vec!["4".into()]),
                Target::Groups(vec![g_sel("1", None, 0, vec![GroupExclusion::Fixture("2".into())])]),
            ]),
            value: AtValue::Level(255.0),
        }
    );
    // Deduplication
    assert_eq!(
        parse_many("g1-f2-f2@full", &mut lenient).unwrap()[0].cmd,
        Command::At {
            target: Target::Groups(vec![g_sel("1", None, 0, vec![GroupExclusion::Fixture("2".into())])]),
            value: AtValue::Level(255.0),
        }
    );

    // Strict mode: quoted names, validation errors, dot-params honor exclusions
    let fixtures = Arc::new(HashMap::from([
        ("1".to_string(), Arc::new(Fixture::new("Par 1", 1, rgb, 0))),
        ("2".to_string(), Arc::new(Fixture::new("Mover 2", 4, sw, 1))),
        ("4".to_string(), f4),
    ]));
    let mut gs = GroupStore::default();
    gs.groups.insert(
        "1".into(),
        Group {
            name: "Left-Right".into(),
            fixtures: vec!["1".into(), "2".into(), "4".into()],
        },
    );
    gs.groups.insert(
        "2".into(),
        Group {
            name: "Sub-Group".into(),
            fixtures: vec!["2".into()],
        },
    );
    let mut st = ParserState {
        fixtures: Some(fixtures.clone()),
        group_store: Some(Arc::new(RwLock::new(gs))),
        ..Default::default()
    };
    st.set_fixture_cells(&fixtures);

    let extract_cmd = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state)
            .unwrap_or_else(|e| panic!("Unexpected error for `{}`: {}", line, e))
            .unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            _ => panic!("Expected AddCue for `{}`", line),
        }
    };

    // g1=[1, 2, 4] -> *2=[1, 4] -> -f1=[4] -> -g2([2])=[4] (has Red on cells)
    assert_eq!(
        extract_cmd("g'Left-Right'*2-f'Par 1'-g'Sub-Group'.red@100", &mut st),
        Command::At {
            target: Target::WithParameters(
                Box::new(Target::Groups(vec![g_sel(
                    "1",
                    Some(2),
                    0,
                    vec![
                        GroupExclusion::Fixture("1".into()),
                        GroupExclusion::Group("2".into()),
                    ],
                )])),
                vec!["Red".into()],
            ),
            value: AtValue::Level(100.0),
        }
    );

    // Dot-param validation honors exclusions: g1=[1(RGB), 2(Mover), 4(Bar)]
    assert!(parse_command_line_with_state("g1-f2.pan@50", &mut st).is_err());
    assert!(parse_command_line_with_state("g1-f1.pan@50", &mut st).is_ok());
    // Excluding all members leaves no fixture with Red
    assert!(parse_command_line_with_state("g1-g1.red@100", &mut st).is_err());

    for bad in [
        "g1-f999@50",
        "g1-g999@50",
        "g1-f50..60@50",
        "g1-@50",
        "g1--f2@50",
        "g1-1@50",
        "g1-bogus@50",
        "g1-g2*2@50",
        "g1.red-f2@50",
        "g1-f2.red-f3@50",
    ] {
        assert!(
            parse_command_line_with_state(bad, &mut st).is_err(),
            "Expected error for `{}`",
            bad
        );
    }
}

#[test]
fn test_numeric_at_level_beats_saved_effect_ids() {
    use crate::engine::command::CueOrId;
    use crate::settings::TimeUnit;
    use crate::store::effect_store::EffectStore;

    let effects = EffectStore::load_from_file("config/show/effects.json", TimeUnit::Seconds);
    let saved_effects = effects.parsed_specs();
    assert!(
        saved_effects.contains_key("3"),
        "expected config/show/effects.json to contain effect id '3'"
    );
    let effect_store = Arc::new(RwLock::new(effects));

    let mut st = ParserState {
        saved_effects,
        effect_store: Some(effect_store),
        ..Default::default()
    };

    let parse_first = |line: &str, state: &mut ParserState| -> Command {
        let cmds = parse_command_line_with_state(line, state)
            .unwrap_or_else(|e| panic!("Unexpected error for `{}`: {}", line, e))
            .unwrap();
        match &cmds[0] {
            SystemCommand::AddCue {
                cue: CueOrId::Cue(c),
                ..
            } => c.parsed_commands[0].cmd.clone(),
            other => panic!("Expected AddCue for `{}`, got {:?}", line, other),
        }
    };

    for (line, expected) in [
        ("f13@3", 3.0_f32),
        ("f13@3/2s", 3.0),
        ("f13@3!", 3.0),
        ("f13@3%", 3.0 * 2.55),
        ("f13@full", 255.0),
        ("f13@237", 237.0),
    ] {
        match parse_first(line, &mut st) {
            Command::At {
                value: AtValue::Level(v),
                ..
            } => assert!((v - expected).abs() < 1e-4, "{}: got {}, expected {}", line, v, expected),
            other => panic!("{}: expected At::Level({}), got {:?}", line, expected, other),
        }
    }

    match parse_first("1@3", &mut st) {
        Command::Channel {
            value: ChannelValue::Level(v),
            ..
        } => assert!((v - 3.0).abs() < 1e-4, "1@3: got {}", v),
        other => panic!("1@3: expected Channel::Level(3.0), got {:?}", other),
    }

    for fx_line in ["f13@fx3", "f13@fxCycle_slow", "f13@fx'Cycle slow'"] {
        assert!(
            matches!(
                parse_first(fx_line, &mut st),
                Command::At {
                    value: AtValue::Effect(_),
                    ..
                }
            ),
            "{}: expected At::Effect",
            fx_line
        );
    }
}
