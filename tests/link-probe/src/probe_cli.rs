use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::hint::black_box;
use dotrs::System::IO::Path;
use dotrs_audio::{AudioQuota, OutputTarget};
use dotrs_audio_cli_core::engine::bus_bgm::BgmSource;
use dotrs_audio_cli_core::engine::bus_capture::CaptureBus;
use dotrs_audio_cli_core::engine::bus_synth::{SynthBus, parse_sfx_archetype};
use dotrs_audio_cli_core::engine::control::{
    BgmSpec, EngineCommand, EngineControlQueue, MemoryOutputCapture, SharedEngineTelemetry,
};
use dotrs_audio_cli_core::engine::meter::{
    BusLevelRaw, METER_BUS_MASTER, SharedMeterState, compute_bus_levels, format_ascii_bar,
    format_meter_snapshot, linear_to_dbfs,
};
use dotrs_audio_cli_core::engine::recorder::{MasterStreamRecorder, RecordingSpec};
use dotrs_audio_cli_core::engine::routing::{
    BackendSettings, MasterFormat, active_backend_from_code, active_backend_to_code,
};
use dotrs_audio_cli_core::engine::worker::{WORKER_CHUNK_FRAMES, WorkerConfig, run_engine_worker};
use dotrs_audio_cli_core::engine::{PatchbayEngine, SYNTH_SLOT_COUNT};
use dotrs_audio_cli_core::shell::{
    BufferOutput, CliSession, CodecCliOptions, InputRouteSpec, MidiProfileArg,
    parse_command_tokens, parse_launch_args, split_semicolon_commands, tokenize_line,
};
use dotrs_audio_cli_core::synth_edit::{
    SynthProject, build_smf_from_project, parse_mnemonic_line, parse_mnemonic_script,
    render_project_mixed,
};
use dotrs_audio_cli_core::tools::bench::run_bench;
use dotrs_audio_cli_core::tools::convert::convert_audio_file;
use dotrs_audio_cli_core::tools::devices::enumerate_all_devices;
use dotrs_audio_cli_core::tools::doctor::run_doctor;
use dotrs_audio_cli_core::tools::encode_out::write_pcm_to_path;
use dotrs_audio_cli_core::tools::info::inspect_audio_file;
use dotrs_audio_cli_core::{CLI_NAME, CLI_VERSION, CliError, CliErrorKind};

fn probe_shell_and_tools(quota: &AudioQuota) {
    let _ = black_box(parse_launch_args(&[String::from("--headless")]));
    if let Ok(cmds) = split_semicolon_commands("help; devices; status; meter 1") {
        for cmd in &cmds {
            if let Ok(tokens) = tokenize_line(cmd) {
                let _ = black_box(parse_command_tokens(&tokens));
            }
        }
    }
    let mut session = CliSession::new(true);
    let mut out = BufferOutput::new();
    let _ = black_box(session.execute_line("help; devices; status; meter 1; quit", &mut out));
    let _ = black_box(enumerate_all_devices(
        true,
        dotrs_audio::LinuxBackendPolicy::PulseThenAlsa,
    ));
    let _ = black_box(inspect_audio_file(Path::new("probe.audio"), quota));
    let _ = black_box(convert_audio_file(
        Path::new("probe_in.wav"),
        Path::new("probe_out.flac"),
        None,
        None,
        &CodecCliOptions::default(),
        quota,
    ));
    let _ = black_box(run_bench(None, quota));
    let _ = black_box(run_doctor(quota));
}

fn probe_synth_and_encode(quota: &AudioQuota) {
    let _ = black_box(parse_mnemonic_line("OSC:  sine A4 0.1s", 1));
    let mut proj = SynthProject::new();
    let _ = black_box(parse_mnemonic_script(
        "OSC:  sine 440Hz 0.05s\nEND:",
        &mut proj,
    ));
    if let Ok(clip) = render_project_mixed(&proj, quota) {
        let opts = CodecCliOptions::default();
        let _ = black_box(write_pcm_to_path(
            Path::new("probe.wav"),
            &clip.samples,
            clip.sample_rate,
            clip.channels,
            &opts,
            quota,
        ));
    }
    let _ = black_box(build_smf_from_project(&proj, quota));
}

fn probe_engine_modules(quota: &AudioQuota) {
    let master = MasterFormat::new();
    let backend = BackendSettings::new();
    let _ = black_box(active_backend_from_code(active_backend_to_code(
        dotrs_audio::ActiveBackend::Null,
    )));
    let out_opts = backend.build_output_options(OutputTarget::Memory, None, master, quota);
    let cap_opts = backend.build_capture_options(&InputRouteSpec::Memory(440.0), master, quota);

    if let Ok(Some(ref co)) = cap_opts
        && let Ok(mut cap_bus) = CaptureBus::open(co, Some(440.0), true)
    {
        let mut cap_buf = [0.0f32; 4];
        let _ = black_box(cap_bus.render_chunk(&mut cap_buf));
        cap_bus.close();
    }

    let bgm_spec = BgmSpec::new("probe.wav", false, MidiProfileArg::Gm);
    let _ = black_box(BgmSource::open(&bgm_spec, master, quota));

    let _ = black_box(parse_sfx_archetype("laser"));
    let mut synth_bus = SynthBus::new(master);
    let mut synth_buf = [0.0f32; 4];
    let _ = black_box(synth_bus.render_chunk(&mut synth_buf));

    let rec_spec = RecordingSpec::new("probe_rec.flac", CodecCliOptions::default());
    if let Ok(mut rec) = MasterStreamRecorder::open(
        Path::new(&rec_spec.path),
        master.sample_rate,
        master.channels,
        &rec_spec.codec,
        quota,
    ) {
        let frames = [0.0f32; 4];
        let _ = black_box(rec.write_frames_f32(&frames));
        let _ = black_box(rec.finalize());
    }

    let meter = SharedMeterState::new();
    let raw = compute_bus_levels(&[0.5f32, -0.5f32], 2, 1.0f32);
    meter.update_bus(METER_BUS_MASTER, raw);
    let _ = black_box(linear_to_dbfs(0.5f32));
    let _ = black_box(format_ascii_bar(-6.0f32));
    let msnap = meter.snapshot(0, 0, 0, 0);
    let _ = black_box(format_meter_snapshot(&msnap));
    let _ = black_box(BusLevelRaw::zero());

    if let Ok(oo) = out_opts {
        let queue = Arc::new(EngineControlQueue::new());
        queue.push(EngineCommand::Stop);
        let telemetry = Arc::new(SharedEngineTelemetry::new());
        let shared_meter = Arc::new(SharedMeterState::new());
        let capture = Arc::new(MemoryOutputCapture::new());
        let cfg = WorkerConfig {
            master,
            output_options: oo,
            capture_options: cap_opts.ok().flatten(),
            memory_input_freq_hz: Some(440.0),
            quota: *quota,
            initial_master_vol: 1.0,
            initial_bgm_vol: 1.0,
            initial_bgm_pan: 0.0,
            initial_bgm_muted: false,
            initial_mic_enabled: false,
            initial_mic_vol: 1.0,
            initial_mic_pan: 0.0,
            initial_mic_muted: false,
            initial_synth_vol: 1.0,
            initial_synth_pan: 0.0,
            initial_synth_muted: false,
            initial_tempo: 1.0,
            initial_bgm: None,
            initial_slots: [const { None }; SYNTH_SLOT_COUNT],
            initial_synth_track: None,
            file_only: true,
            initial_recording: None,
        };
        run_engine_worker(cfg, queue, telemetry, shared_meter, capture);
        let _ = black_box(WORKER_CHUNK_FRAMES);
    }

    let mut engine = PatchbayEngine::new(*quota);
    let _ = black_box(engine.set_output_route(OutputTarget::Memory, None));
    let _ = black_box(engine.set_input_route(InputRouteSpec::Memory(440.0)));
    let _ = black_box(engine.set_output_file_route(rec_spec));
    let _ = black_box(engine.meter_snapshot());
    let _ = black_box(engine.telemetry_snapshot());
    let _ = black_box(engine.start_recording("probe_live.wav", CodecCliOptions::default()));
    let _ = black_box(engine.stop_recording());
    engine.stop();
}

/// `dotrs-audio-cli-core` の全公開モジュールを DCE 除去から保護して到達させます。
pub fn probe_all_cli_modules() {
    let err = CliError::new(CliErrorKind::InvalidArgs, "probe").with_line(1);
    let _ = black_box(format!("{CLI_NAME} {CLI_VERSION}: {err}"));
    let quota = AudioQuota::new();
    probe_shell_and_tools(&quota);
    probe_synth_and_encode(&quota);
    probe_engine_modules(&quota);
}
