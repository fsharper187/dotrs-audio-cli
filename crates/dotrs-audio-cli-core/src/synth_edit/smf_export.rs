use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    MidiChannelEvent, SmfFile, SmfFormat, SmfMetaEvent, SmfTimeDivision, SmfTrack, SmfTrackEvent,
};
use dotrs_audio::{
    AudioQuota, DEFAULT_PPQN, NotePitch, SeqEvent, TrackTarget, parse_mml_track,
    quota_to_sequencer_quota,
};

use crate::error::{CliError, CliErrorKind, CliResult};
use crate::synth_edit::ast::{MmlVoiceSpec, SynthProject, VoiceSourceSpec};

#[derive(Clone)]
enum AbsSmfEvent {
    Tempo(u32),
    NoteOn { ch: u8, note: u8, vel: u8 },
    NoteOff { ch: u8, note: u8 },
}

fn note_pitch_to_midi(pitch: NotePitch, target: TrackTarget) -> (u8, u8) {
    let ch = match target {
        TrackTarget::ChiptunePulse1 => 0,
        TrackTarget::ChiptunePulse2 => 1,
        TrackTarget::ChiptuneTriangle => 2,
        TrackTarget::ChiptuneNoise | TrackTarget::ChiptuneDpcm => 9,
        TrackTarget::SynthSlot(slot) => slot.min(7),
    };
    let note = match pitch {
        NotePitch::Midi(m) => m.min(127),
        NotePitch::FreqHz(hz) => {
            if hz.is_finite() && hz > 0.0 {
                let approx = MathF::round(69.0 + 12.0 * MathF::log2(hz / 440.0));
                approx.clamp(0.0, 127.0) as u8
            } else {
                60
            }
        }
        NotePitch::NoisePeriod { period_index, .. } => 36u8.saturating_add(period_index.min(15)),
        NotePitch::DpcmTrigger { .. } => 36,
    };
    (ch, note)
}

/// プロジェクト内の `MML:` ボイス群から標準 MIDI ファイル（`.mid`）を構築します。
pub fn build_smf_from_project(project: &SynthProject, quota: &AudioQuota) -> CliResult<SmfFile> {
    let mml_voices: Vec<&MmlVoiceSpec> = project
        .voices
        .iter()
        .filter_map(|v| match &v.source {
            VoiceSourceSpec::Mml(m) => Some(m),
            _ => None,
        })
        .collect();
    if mml_voices.is_empty() {
        return Err(CliError::new(
            CliErrorKind::InvalidState,
            "SMF (.mid) 書き出しには 1 つ以上の MML: ボイスが必要です",
        ));
    }

    let seq_quota = quota_to_sequencer_quota(quota);
    let format = if mml_voices.len() == 1 {
        SmfFormat::Format0
    } else {
        SmfFormat::Format1
    };
    let mut smf = SmfFile::new(
        format,
        SmfTimeDivision::TicksPerQuarter(DEFAULT_PPQN as u16),
    );

    for mml in mml_voices {
        let compiled = parse_mml_track(mml.target, &mml.body, &seq_quota)?;
        let mut scheduled: Vec<(u64, u8, AbsSmfEvent)> = Vec::new();
        for ev in compiled.events() {
            match ev.event {
                SeqEvent::SetTempoBpm(bpm) => {
                    let safe_bpm = u32::from(bpm.max(20));
                    let us_per_qn = 60_000_000u32 / safe_bpm;
                    scheduled.push((ev.tick, 0, AbsSmfEvent::Tempo(us_per_qn)));
                }
                SeqEvent::NoteOn {
                    pitch,
                    gate_ticks,
                    velocity,
                    ..
                } => {
                    let (ch, note) = note_pitch_to_midi(pitch, mml.target);
                    let vel = (u16::from(velocity.min(15)).saturating_mul(8)).min(127) as u8;
                    scheduled.push((ev.tick, 2, AbsSmfEvent::NoteOn { ch, note, vel }));
                    let off_tick = ev.tick.saturating_add(gate_ticks.max(1));
                    scheduled.push((off_tick, 1, AbsSmfEvent::NoteOff { ch, note }));
                }
                SeqEvent::NoteOff => {}
                _ => {}
            }
        }
        scheduled.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut track = SmfTrack::new();
        let mut prev_tick = 0u64;
        for (abs_tick, _, event) in scheduled {
            let delta = abs_tick.saturating_sub(prev_tick).min(u32::MAX as u64) as u32;
            prev_tick = abs_tick;
            match event {
                AbsSmfEvent::Tempo(us_per_qn) => {
                    track.push(SmfTrackEvent::meta(
                        delta,
                        SmfMetaEvent::SetTempo(us_per_qn),
                    ));
                }
                AbsSmfEvent::NoteOn { ch, note, vel } => {
                    track.push(SmfTrackEvent::channel(
                        delta,
                        MidiChannelEvent::NoteOn {
                            channel: ch,
                            note,
                            velocity: vel,
                        },
                    ));
                }
                AbsSmfEvent::NoteOff { ch, note } => {
                    track.push(SmfTrackEvent::channel(
                        delta,
                        MidiChannelEvent::NoteOff {
                            channel: ch,
                            note,
                            velocity: 0,
                        },
                    ));
                }
            }
        }
        track.push(SmfTrackEvent::meta(0, SmfMetaEvent::EndOfTrack));
        smf.tracks.push(track);
    }

    Ok(smf)
}
