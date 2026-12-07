//! Process-scoped transparent-layer launch for the explicitly selected target.
use crate::support::{hash, write_json, Result};
use serde_json::{json, Value};
use std::{ffi::OsString, fs, path::PathBuf, process::Command};
#[path = "../../streamline-sr-preset.rs"]
mod sr_preset;
#[path = "../../streamline-target-policy.rs"]
mod target_policy;
pub(super) fn run(args: &[OsString]) -> Result<()> {
    if args.first().is_some_and(|a| a == "--verify") {
        if args.len() != 2 {
            return Err("--verify requires one session path".into());
        }
        return crate::session_verify::verify(&PathBuf::from(&args[1]));
    }
    // Backend selection belongs to the launcher, not the layer's Cargo features.
    let xess = launch_backend(args)?;
    let (mut layer, mut session, mut game, mut runtime) = (None, None, None, None);
    let mut xess_runtime = None;
    let mut vfg_runtime = None;
    let mut fg_switchable = false;
    let mut target = None;
    let mut expected_target_hash = None;
    let mut allow_unverified = false;
    let mut sdk_off = false;
    let mut fg = false;
    let mut scale_probe = false;
    let mut scale_copy = false;
    let mut scale_replace = false;
    let mut sr_scale: Option<u16> = None;
    let mut sr_mode = String::from("off");
    let mut sr_preset = sr_preset::StreamlineSrPreset::default();
    let mut reflex_ab = false;
    let mut bounded = false;
    let mut reference_params = false;
    let mut motion_estimate = false;
    let mut native_nr = false;
    let mut nr_runtime = None;
    let mut nr_bridge = None;
    let mut validation_dir = None;
    let mut nr_intensity = 1.0f32;
    let mut nr_readback = false;
    let mut nr_performance = false;
    // The independent XeSS component is a production launcher. Its frame events
    // are not the Streamline diagnostic verifier's presentation contract.
    let mut graphics_launch = xess;
    let mut fixed_runtime = false;
    let mut nr_initial_off = false;
    let mut nr_consolidated = false;
    let mut nr_inference_scale = 100u32;
    let mut nr_inference_max_edge = 0u32;
    let mut input_scale = 100u32;
    let mut input_max_edge = 0u32;
    let advanced: streamline_probe_layer::advanced_settings::AdvancedSettings =
        match std::env::var("NS_STREAMLINE_ADVANCED_SETTINGS") {
            Ok(value) => serde_json::from_str(&value)?,
            Err(std::env::VarError::NotPresent) => Default::default(),
            Err(error) => return Err(error.into()),
        };
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        if flag == "--backend" {
            args.next().ok_or("missing backend")?;
            continue;
        }
        if flag == "--input-scale" {
            input_scale = args
                .next()
                .and_then(|v| v.to_str())
                .ok_or("missing input scale")?
                .parse()?;
            if !(50..=100).contains(&input_scale) {
                return Err("input scale must be 50..100 percent".into());
            }
            continue;
        }
        if flag == "--input-max-edge" {
            input_max_edge = args
                .next()
                .and_then(|v| v.to_str())
                .ok_or("missing input max edge")?
                .parse()?;
            if !streamline_probe_layer::advanced_settings::valid_nr_inference_max_edge(
                input_max_edge,
            ) {
                return Err("input max edge must be 0 or 320..8192 pixels".into());
            }
            continue;
        }
        if flag == "--nr-inference-max-edge" {
            nr_inference_max_edge = args
                .next()
                .and_then(|v| v.to_str())
                .ok_or("missing NR inference max edge")?
                .parse()?;
            if !streamline_probe_layer::advanced_settings::valid_nr_inference_max_edge(
                nr_inference_max_edge,
            ) {
                return Err("NR inference max edge must be 0 or 320..8192 pixels".into());
            }
            continue;
        }
        if flag == "--nr-inference-scale" {
            nr_inference_scale = args
                .next()
                .and_then(|v| v.to_str())
                .ok_or("missing NR inference scale")?
                .parse()?;
            if !(50..=100).contains(&nr_inference_scale) {
                return Err("NR inference scale must be 50..100 percent".into());
            }
            continue;
        }
        if flag == "--nr-consolidated" {
            nr_consolidated = true;
            continue;
        }
        if flag == "--graphics-launch" {
            graphics_launch = true;
            sdk_off = !xess;
            continue;
        }
        if flag == "--fixed-runtime" {
            fixed_runtime = true;
            continue;
        }
        if flag == "--nr-initial-off" {
            nr_initial_off = true;
            continue;
        }
        if flag == "--nr-performance" {
            nr_performance = true;
            continue;
        }
        if flag == "--nr-readback" {
            nr_readback = true;
            continue;
        }
        if flag == "--fg-switchable" {
            fg_switchable = true;
            continue;
        }
        if flag == "--native-nr" {
            native_nr = true;
            sdk_off = true;
            motion_estimate = true;
            continue;
        }
        if flag == "--nr-intensity" {
            nr_intensity = args
                .next()
                .and_then(|v| v.to_str())
                .ok_or("missing NR intensity")?
                .parse()?;
            if !nr_intensity.is_finite() || !(0.0..=2.0).contains(&nr_intensity) {
                return Err("NR intensity must be 0..2".into());
            }
            continue;
        }
        if flag == "--scale-replace-probe" {
            scale_replace = true;
            scale_copy = true;
            scale_probe = true;
            continue;
        }
        if flag == "--scale-copy-probe" {
            scale_copy = true;
            scale_probe = true;
            continue;
        }
        if flag == "--scale-probe" {
            scale_probe = true;
            continue;
        }
        if flag == "--sr-scale" {
            let value = args
                .next()
                .and_then(|s| s.to_str())
                .ok_or("missing SR scale")?
                .parse::<u16>()?;
            if !(50..=200).contains(&value) {
                return Err("SR scale must be 50..200 percent".into());
            }
            sr_scale = Some(value);
            continue;
        }
        if flag == "--sr-preset" {
            sr_preset = args
                .next()
                .and_then(|v| v.to_str())
                .and_then(sr_preset::StreamlineSrPreset::parse)
                .ok_or("invalid SR preset")?;
            continue;
        }
        if flag == "--sr-mode" {
            let value = args
                .next()
                .and_then(|s| s.to_str())
                .ok_or("missing SR mode")?;
            if !["off", "quality", "balanced", "performance", "dlaa"].contains(&value) {
                return Err("invalid SR mode".into());
            }
            sr_mode = value.to_owned();
            continue;
        }
        if flag == "--nvof" || flag == "--estimate-motion" {
            motion_estimate = true;
            continue;
        }
        if flag == "--reference-params" {
            reference_params = true;
            continue;
        }
        if flag == "--expected-target-sha256" {
            if expected_target_hash.is_some() {
                return Err("duplicate target hash".into());
            }
            expected_target_hash = Some(
                args.next()
                    .ok_or("missing target hash")?
                    .to_str()
                    .ok_or("invalid target hash")?
                    .to_owned(),
            );
            continue;
        }
        if flag == "--allow-unverified-target" {
            allow_unverified = true;
            continue;
        }
        if flag == "--bounded" {
            bounded = true;
            continue;
        }
        if flag == "--reflex-ab" {
            bounded = true;
            reflex_ab = true;
            continue;
        }
        if flag == "--fg" {
            sdk_off = true;
            fg = true;
            continue;
        }
        if flag == "--sdk-off" {
            sdk_off = true;
            continue;
        }
        let slot = match flag.to_str() {
            Some("--target") => &mut target,
            Some("--layer") => &mut layer,
            Some("--session") => &mut session,
            Some("--game") => &mut game,
            Some("--runtime") => &mut runtime,
            Some("--xess-runtime") => &mut xess_runtime,
            Some("--vfg-runtime") => &mut vfg_runtime,
            Some("--nr-runtime") => &mut nr_runtime,
            Some("--nr-bridge") => &mut nr_bridge,
            Some("--validation-dir") => &mut validation_dir,
            _ => return Err("unknown target probe argument".into()),
        };
        if slot.is_some() {
            return Err("duplicate argument".into());
        }
        let path = PathBuf::from(args.next().ok_or("missing argument")?);
        if !path.is_absolute() {
            return Err("absolute path required".into());
        }
        *slot = Some(path);
    }
    if scale_probe && sdk_off {
        return Err("--scale-probe requires transparent mode (no --fg/--sdk-off)".into());
    }
    if native_nr && !cfg!(feature = "native-nr") {
        return Err("native NR requires a native-nr build".into());
    }
    if nr_readback && !native_nr {
        return Err("--nr-readback requires --native-nr".into());
    }
    if nr_initial_off && !native_nr {
        return Err("--nr-initial-off requires --native-nr".into());
    }
    if nr_consolidated && !native_nr {
        return Err("--nr-consolidated requires --native-nr".into());
    }
    if nr_inference_scale != 100 && (!native_nr || nr_readback) {
        return Err(
            "--nr-inference-scale requires --native-nr without legacy --nr-readback".into(),
        );
    }
    if nr_inference_max_edge != 0 && (!native_nr || nr_readback) {
        return Err(
            "--nr-inference-max-edge requires --native-nr without legacy --nr-readback".into(),
        );
    }
    if graphics_launch
        && (nr_performance
            || nr_readback
            || validation_dir.is_some()
            || scale_probe
            || bounded
            || reflex_ab)
    {
        return Err(
            "normal graphics launch cannot include diagnostic, readback or validation flags".into(),
        );
    }
    if nr_performance && (!native_nr || nr_readback || validation_dir.is_some()) {
        return Err(
            "--nr-performance requires --native-nr without --nr-readback or --validation-dir"
                .into(),
        );
    }
    if !native_nr && (nr_runtime.is_some() || nr_bridge.is_some() || validation_dir.is_some()) {
        return Err("NR paths require --native-nr".into());
    }
    if sr_mode != "off" && !fg && !native_nr && !graphics_launch {
        return Err("SR currently requires --fg presentation integration".into());
    }
    if motion_estimate && !fg && !native_nr && !graphics_launch {
        return Err("--nvof requires --fg".into());
    }
    if reference_params && !fg {
        return Err("--reference-params requires --fg".into());
    }
    if bounded && !fg {
        return Err("--bounded/--reflex-ab requires --fg".into());
    }
    if xess
        && (sdk_off
            || native_nr
            || fg
            || sr_mode != "off"
            || fg_switchable
            || xess_runtime.is_some())
    {
        return Err("independent XeSS cannot use NVIDIA or hybrid launch flags".into());
    }
    let baseline: Value = serde_json::from_str(include_str!("../target-profile.json"))?;
    let executable = dunce::canonicalize(
        target.unwrap_or_else(|| PathBuf::from(baseline["executable"].as_str().unwrap())),
    )?;
    target_policy::validate_executable(&executable)?;
    let target_hash = hash(&executable)?;
    if expected_target_hash
        .as_ref()
        .is_some_and(|expected| expected != &target_hash)
    {
        return Err("target changed since installation check".into());
    }
    let compatibility = target_policy::classify(&executable, &target_hash, true);
    compatibility.authorize(allow_unverified)?;
    let family = target_policy::TargetFamily::detect(&executable, &target_hash);
    if scale_copy && compatibility != target_policy::Compatibility::Verified {
        return Err("GPU copy trial requires the pinned verified executable".into());
    }
    // An unknown build must not inherit the verified build's version or publisher metadata.
    let profile = if compatibility == target_policy::Compatibility::Verified {
        let mut profile = baseline;
        profile["executable"] = json!(executable);
        profile
    } else {
        json!({"executable":executable,"sha256":target_hash,"version":null,"build_test":target_policy::build_test(&target_hash),"publisher_authenticity_verified":false})
    };
    let layer = dunce::canonicalize(layer.ok_or("missing --layer")?)?;
    let hybrid = advanced.fg.backend == streamline_probe_layer::advanced_settings::FgBackend::Xess;
    let vfg = advanced.fg.backend == streamline_probe_layer::advanced_settings::FgBackend::Vfg;
    let _vfg_files = if vfg {
        if !cfg!(feature = "nvidia-vfg") || !graphics_launch || xess || fg_switchable {
            return Err("VFG requires the NVIDIA graphics component with VFG support".into());
        }
        let bytes = fs::read(&layer)?;
        let marker = streamline_probe_layer::advanced_settings::VFG_MARKER;
        if !bytes.windows(marker.len()).any(|v| v == marker) {
            return Err("selected graphics component does not support VFG".into());
        }
        let dir = dunce::canonicalize(vfg_runtime.as_ref().ok_or("missing --vfg-runtime")?)?;
        let manifest: Value =
            serde_json::from_str(include_str!("../../streamline-vfg-runtime.json"))?;
        let files = manifest["files"]
            .as_object()
            .ok_or("invalid VFG runtime manifest")?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
                && !files.contains_key(&entry.file_name().to_string_lossy().into_owned())
            {
                return Err("unexpected DLL in the VFG runtime directory".into());
            }
        }
        let paths: Vec<_> = files.keys().map(|name| dir.join(name)).collect();
        let handles = streamline_probe_layer::runtime_files::hold(
            &paths,
            streamline_probe_layer::runtime_files::Access::Runtime,
        )?;
        for (name, digest) in files {
            if hash(&dir.join(name))? != digest.as_str().ok_or("invalid VFG runtime hash")? {
                return Err(format!("VFG runtime hash mismatch: {name}").into());
            }
        }
        vfg_runtime = Some(dir);
        handles
    } else if vfg_runtime.is_some() {
        return Err("--vfg-runtime requires the VFG backend".into());
    } else {
        Vec::new()
    };
    let mut hybrid_paths = Vec::new();
    if hybrid || fg_switchable {
        if !cfg!(feature = "hybrid-xess-fg") || !graphics_launch {
            return Err("DLSS/XeSS mixed mode requires the hybrid graphics component".into());
        }
        let bytes = fs::read(&layer)?;
        let marker = streamline_probe_layer::advanced_settings::HYBRID_FG_MARKER;
        if !bytes.windows(marker.len()).any(|v| v == marker) {
            return Err("update the graphics component for DLSS/XeSS mixed mode".into());
        }
        if fg_switchable
            && !bytes
                .windows(b"NS_EMU_FG_SWITCH_V1".len())
                .any(|v| v == b"NS_EMU_FG_SWITCH_V1")
        {
            return Err("update the graphics component for FG hot switching".into());
        }
        let dir = dunce::canonicalize(
            xess_runtime
                .as_ref()
                .ok_or("missing --xess-runtime; install the XeSS component")?,
        )?;
        for (base, contents) in [
            (
                &dir,
                include_str!("../../../tools/xess-fg-diagnostics/sdk.json"),
            ),
            (
                &dir.join("D3D12"),
                include_str!("../../../tools/xess-fg-diagnostics/agility.json"),
            ),
        ] {
            let manifest: Value = serde_json::from_str(contents)?;
            for file in manifest["files"]
                .as_array()
                .ok_or("invalid XeSS runtime contract")?
            {
                let name = file["path"].as_str().ok_or("invalid XeSS runtime file")?;
                if name.ends_with(".dll") {
                    let path = base.join(name);
                    if hash(&path)? != file["sha256"].as_str().ok_or("invalid XeSS hash")? {
                        return Err(format!("XeSS runtime hash mismatch: {name}").into());
                    }
                    hybrid_paths.push(path);
                }
            }
        }
        xess_runtime = Some(dir);
    } else if xess_runtime.is_some() {
        return Err("--xess-runtime requires the XeSS FG backend".into());
    }
    let _hybrid_files = streamline_probe_layer::runtime_files::hold(
        &hybrid_paths,
        streamline_probe_layer::runtime_files::Access::Runtime,
    )?;
    #[cfg(not(feature = "sdk-bridge"))]
    let _ = &xess_runtime;
    if !advanced.optical_flow.is_default() {
        let bytes = fs::read(&layer)?;
        let marker = streamline_probe_layer::advanced_settings::OPTICAL_FLOW_MARKER;
        if !bytes.windows(marker.len()).any(|v| v == marker) {
            return Err("selected layer does not support optical-flow settings; update it or restore optical-flow defaults".into());
        }
    }
    if input_scale != 100 || input_max_edge != 0 {
        if !graphics_launch
            || nr_readback
            || nr_inference_scale != 100
            || nr_inference_max_edge != 0
        {
            return Err("shared input scaling requires --graphics-launch and cannot combine with legacy NR resizing/readback".into());
        }
        let bytes = fs::read(&layer)?;
        let marker = streamline_probe_layer::advanced_settings::INPUT_SCALING_MARKER;
        if !bytes.windows(marker.len()).any(|v| v == marker) {
            return Err("selected layer does not support shared input scaling; update it".into());
        }
    }
    if nr_consolidated || nr_inference_scale != 100 || nr_inference_max_edge != 0 {
        let bytes = fs::read(&layer)?;
        for (needed, marker) in [
            (
                nr_consolidated,
                streamline_probe_layer::advanced_settings::NR_CONSOLIDATED_MARKER,
            ),
            (
                nr_inference_scale != 100 && nr_inference_max_edge == 0,
                streamline_probe_layer::advanced_settings::NR_INFERENCE_SCALE_MARKER,
            ),
            (
                nr_inference_max_edge != 0,
                streamline_probe_layer::advanced_settings::NR_INFERENCE_CAP_MARKER,
            ),
        ] {
            if needed && !bytes.windows(marker.len()).any(|v| v == marker) {
                return Err("selected layer does not support the requested NR scheduling/resizing experiment; update it".into());
            }
        }
    }
    if !advanced.nr.second_pass.is_default() {
        let bytes = fs::read(&layer)?;
        let marker = streamline_probe_layer::advanced_settings::NR_INTERPASS_MARKER;
        if !advanced.nr.second_pass.interpass.is_default()
            && !bytes.windows(marker.len()).any(|v| v == marker)
        {
            return Err("selected layer does not support NR interpass preparation; rebuild/update it or restore interpass defaults".into());
        }
        let marker = streamline_probe_layer::advanced_settings::NR_TWO_PASS_MARKER;
        if !bytes.windows(marker.len()).any(|v| v == marker) {
            return Err("selected layer does not support two-pass NR; rebuild/update it or restore second-pass defaults".into());
        }
    }
    if !advanced.nr.look.is_default() {
        let bytes = fs::read(&layer)?;
        for (needed, marker, name) in [
            (
                advanced.nr.look.needs_experiments(),
                streamline_probe_layer::advanced_settings::NR_LOOK_EXPERIMENTS_MARKER,
                "NR Look color experiments/diagnostics",
            ),
            (
                advanced.nr.look.temporal.mode.persistent(),
                streamline_probe_layer::advanced_settings::NR_PERSISTENCE_MARKER,
                "NR persistent temporal mode",
            ),
            (
                !advanced.nr.look.scope.is_default(),
                streamline_probe_layer::advanced_settings::NR_LOOK_SCOPE_MARKER,
                "NR Look scope",
            ),
            (
                advanced.nr.look.temporal.needs_extended_support(),
                streamline_probe_layer::advanced_settings::NR_TEMPORAL_MODES_MARKER,
                "NR temporal modes/sampling",
            ),
        ] {
            if needed && !bytes.windows(marker.len()).any(|v| v == marker) {
                return Err(format!(
                    "selected layer does not support {name}; update it or restore defaults"
                )
                .into());
            }
        }
        let temporal_marker = streamline_probe_layer::advanced_settings::NR_TEMPORAL_LOOK_MARKER;
        if !advanced.nr.look.temporal.is_default()
            && !bytes
                .windows(temporal_marker.len())
                .any(|v| v == temporal_marker)
        {
            return Err("selected layer does not support temporal NR Look; update it or restore temporal defaults".into());
        }
        let marker = streamline_probe_layer::advanced_settings::NR_LOOK_MARKER;
        if !bytes.windows(marker.len()).any(|v| v == marker) {
            return Err("selected layer does not support NR Look; rebuild/update the layer or restore neutral Look settings".into());
        }
        let marker = streamline_probe_layer::advanced_settings::NR_SPATIAL_LOOK_MARKER;
        if !advanced.nr.look.spatial.is_default()
            && !bytes.windows(marker.len()).any(|v| v == marker)
        {
            return Err("selected layer does not support spatial NR Look; update the layer or restore spatial defaults".into());
        }
    }
    #[cfg(feature = "native-nr")]
    if native_nr {
        unsafe {
            let module = libloading::Library::new(&layer)?;
            let version = *module.get::<unsafe extern "C" fn() -> u64>(b"nrLayerAbi\0")?;
            if version() != 0x0001_0000_0000_0001 {
                return Err("native NR layer ABI mismatch".into());
            }
        }
    }
    let session = session.ok_or("missing --session")?;
    let _xess_files = if xess {
        let root =
            std::env::var_os("NS_EMU_XESS_COMPONENT_ROOT").ok_or("missing XeSS component root")?;
        let root = dunce::canonicalize(root)?;
        let files = [
            "libxess.dll",
            "bin/libxess_fg.dll",
            "bin/libxell.dll",
            "D3D12/D3D12Core.dll",
            "D3D12/d3d12SDKLayers.dll",
            "D3D12/D3D12StateObjectCompiler.dll",
            "package.json",
        ];
        let mut paths: Vec<_> = files.iter().map(|name| root.join(name)).collect();
        paths.push(layer.clone());
        streamline_probe_layer::runtime_files::hold(
            &paths,
            streamline_probe_layer::runtime_files::Access::Runtime,
        )?
    } else {
        Vec::new()
    };
    for key in [
        "VK_INSTANCE_LAYERS",
        "VK_LOADER_LAYERS_ENABLE",
        "VK_LOADER_LAYERS_ALLOW",
    ] {
        if std::env::var_os(key).is_some_and(|x| !x.is_empty()) {
            return Err(format!("unsupported inherited {key}").into());
        }
    }
    if let Some(game) = &game {
        if !game.is_file() {
            return Err("game path does not exist".into());
        }
    }
    fs::create_dir(&session)?;
    let session = dunce::canonicalize(session)?;
    if sdk_off && !cfg!(feature = "sdk-bridge") {
        return Err("SDK target mode requires sdk-bridge build".into());
    }
    if fixed_runtime && !graphics_launch {
        return Err("NS_EMU_FIXED_RUNTIME_V1 requires --graphics-launch".into());
    }
    let runtime_dest = if fixed_runtime {
        dunce::canonicalize(runtime.as_ref().ok_or("missing --runtime")?)?
    } else {
        session.join("runtime")
    };
    // Hold shared, read-only handles across the entire target process lifetime.
    // This guard is independent of whether the toolbox remains open.
    let _runtime_files = if fixed_runtime {
        let mut paths: Vec<_> = fs::read_dir(&runtime_dest)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("dll" | "exe")))
            .collect();
        paths.push(layer.clone());
        if let Some(path) = &nr_runtime {
            paths.push(path.clone());
        }
        if let Some(path) = &nr_bridge {
            paths.push(path.clone());
        }
        streamline_probe_layer::runtime_files::hold(
            &paths,
            streamline_probe_layer::runtime_files::Access::Runtime,
        )?
    } else {
        Vec::new()
    };
    let sdk_logs = if fixed_runtime {
        let logs = session.join("sdk");
        fs::create_dir(&logs)?;
        logs
    } else {
        // Standalone diagnostics and their acceptance verifier retain sl.log
        // beside the private runtime copy.
        runtime_dest.clone()
    };
    #[cfg(feature = "sdk-bridge")]
    if sdk_off {
        let runtime = runtime.ok_or("missing --runtime")?;
        if !fixed_runtime {
            fs::create_dir(&runtime_dest)?;
        }
        if fg || graphics_launch || (native_nr && sr_mode != "off") {
            for name in crate::runtime::SR_PLUGINS {
                crate::runtime::verify_sr(&runtime.join(name), name)?;
                if !fixed_runtime {
                    fs::copy(runtime.join(name), runtime_dest.join(name))?;
                }
                crate::runtime::verify_sr(&runtime_dest.join(name), name)?;
            }
        }
        for name in crate::runtime::PLUGINS {
            crate::runtime::verify_runtime(&runtime.join(name), name, true)?;
            if !fixed_runtime {
                fs::copy(runtime.join(name), runtime_dest.join(name))?;
            }
            crate::runtime::verify_runtime(&runtime_dest.join(name), name, true)?;
        }
    }
    #[cfg(not(feature = "sdk-bridge"))]
    let _ = runtime;
    #[cfg(feature = "native-nr")]
    let mut nr_files = Value::Null;
    #[cfg(not(feature = "native-nr"))]
    let nr_files = Value::Null;
    #[cfg(feature = "native-nr")]
    if native_nr {
        let source = nr_runtime.as_ref().ok_or("missing --nr-runtime")?;
        let bridge = nr_bridge.as_ref().ok_or("missing --nr-bridge")?;
        if bridge.file_name().and_then(|s| s.to_str()) != Some("nvngx.dll") {
            return Err("NR bridge must be named nvngx.dll".into());
        }
        let nr_hash = crate::nr_package::verify(source, &crate::nr_package::RUNTIMES)?;
        let bridge_hash = crate::nr_package::verify(bridge, &[crate::nr_package::BRIDGE])?;
        if !fixed_runtime {
            let dir = session.join("nr");
            fs::create_dir(&dir)?;
            fs::copy(source, dir.join("nvngx_dlssnr.dll"))?;
            fs::copy(bridge, dir.join("nvngx.dll"))?;
            crate::nr_package::verify(&dir.join("nvngx_dlssnr.dll"), &[nr_hash.as_str()])?;
            crate::nr_package::verify(&dir.join("nvngx.dll"), &[bridge_hash.as_str()])?;
        }
        let mut validation_files = Value::Null;
        if !nr_performance && !graphics_launch {
            let validation = validation_dir
                .as_ref()
                .ok_or("native NR experiment requires --validation-dir")?;
            let manifest = crate::nr_package::verify(
                &validation.join("VkLayer_khronos_validation.json"),
                &["672a281330703083230ff02cabdd1afd524b600e0a11ae8610119e06e4183b02"],
            )?;
            let dll = crate::nr_package::verify(
                &validation.join("VkLayer_khronos_validation.dll"),
                &["2acc317ef880f73a9862f23a964694c03f531b866fab6d70f1412fcbae60caac"],
            )?;
            validation_files = json!({"manifest_sha256":manifest,"dll_sha256":dll});
        }
        nr_files = json!({"runtime_sha256":nr_hash,"bridge_sha256":bridge_hash,"validation_manifest_sha256":validation_files["manifest_sha256"],"validation_dll_sha256":validation_files["dll_sha256"],"synthetic_depth":true});
    }
    let manifests = session.join("manifests");
    fs::create_dir(&manifests)?;
    write_json(
        &manifests.join("probe.json"),
        &json!({"file_format_version":"1.2.0","layer":{"name":"VK_LAYER_NSEMU_streamline_probe","type":"GLOBAL","library_path":layer,"api_version":"1.3.0","implementation_version":"1","description":"Process-scoped transparent target diagnostic","functions":{"vkNegotiateLoaderLayerInterfaceVersion":"vkNegotiateLoaderLayerInterfaceVersion"}}}),
    )?;
    let mut paths = vec![manifests];
    if let Some(dir) = &validation_dir {
        paths.push(dir.clone());
    }
    if let Some(old) = std::env::var_os("VK_LAYER_PATH") {
        paths.extend(std::env::split_paths(&old));
    }
    let disable = if native_nr || vfg {
        "~implicit~".into()
    } else {
        match std::env::var("VK_LOADER_LAYERS_DISABLE") {
            Ok(old) if !old.is_empty() => format!("{old},VK_LAYER_reshade"),
            _ => "VK_LAYER_reshade".into(),
        }
    };
    let mut command = Command::new(&executable);
    command
        .current_dir(executable.parent().unwrap())
        .env(
            "NS_STREAMLINE_SCALE_COPY",
            if scale_copy { "1" } else { "0" },
        )
        .env(
            "NS_STREAMLINE_SCALE_REPLACE",
            if scale_replace { "1" } else { "0" },
        )
        .env("VK_LAYER_PATH", std::env::join_paths(paths)?)
        .env(
            "VK_INSTANCE_LAYERS",
            if native_nr && !nr_performance && !graphics_launch {
                "VK_LAYER_NSEMU_streamline_probe;VK_LAYER_KHRONOS_validation"
            } else {
                "VK_LAYER_NSEMU_streamline_probe"
            },
        )
        .env("VK_LOADER_LAYERS_DISABLE", &disable)
        .env("VK_LOADER_DEBUG", "error,warn,layer")
        .env(
            "NS_STREAMLINE_SCALE_PROBE",
            if scale_probe { "1" } else { "0" },
        )
        .env("NS_STREAMLINE_LIVE_DIR", &session)
        .env("NS_STREAMLINE_PROBE_EXE", &executable)
        .env("NS_STREAMLINE_PROBE_TRACE", session.join("layer.jsonl"))
        .env("NS_STREAMLINE_TARGET_SDK", if sdk_off { "1" } else { "0" })
        .env("NS_STREAMLINE_TARGET_RUNTIME", &runtime_dest)
        .env("NS_STREAMLINE_TARGET_LOGS", &sdk_logs)
        .env("NS_STREAMLINE_TARGET_FG", if fg { "1" } else { "0" })
        // Eden/yuzu use the completed presentation image. Their native texture
        // path must not inherit the pinned Ryujinx shader/descriptor contract.
        .env("NS_STREAMLINE_TARGET_FAMILY", family.as_str())
        .env(
            "NS_STREAMLINE_GRAPHICS_RUNTIME",
            if graphics_launch { "1" } else { "0" },
        )
        .env("NS_STREAMLINE_NATIVE_NR", if native_nr { "1" } else { "0" })
        .env(
            "NS_STREAMLINE_NR_CONSOLIDATED",
            if nr_consolidated { "1" } else { "0" },
        )
        .env(
            "NS_STREAMLINE_NR_INFERENCE_SCALE",
            nr_inference_scale.to_string(),
        )
        .env("NS_STREAMLINE_INPUT_SCALE", input_scale.to_string())
        .env("NS_STREAMLINE_INPUT_MAX_EDGE", input_max_edge.to_string())
        .env(
            "NS_STREAMLINE_NR_INFERENCE_MAX_EDGE",
            nr_inference_max_edge.to_string(),
        )
        .env(
            "NS_STREAMLINE_NR_INITIAL_ENABLED",
            if nr_initial_off { "0" } else { "1" },
        )
        .env(
            "NS_STREAMLINE_NR_VALIDATION",
            if native_nr && !nr_performance && !graphics_launch {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "NS_STREAMLINE_NR_RUNTIME",
            if fixed_runtime {
                nr_runtime.clone().unwrap_or_default()
            } else {
                session.join("nr/nvngx_dlssnr.dll")
            },
        )
        .env(
            "NS_STREAMLINE_NR_BRIDGE",
            if fixed_runtime {
                nr_bridge.clone().unwrap_or_default()
            } else {
                session.join("nr/nvngx.dll")
            },
        )
        .env("NS_STREAMLINE_NR_INTENSITY", nr_intensity.to_string())
        .env(
            "NS_STREAMLINE_ADVANCED_SETTINGS",
            serde_json::to_string(&advanced)?,
        )
        .env(
            "NS_STREAMLINE_NR_READBACK",
            if nr_readback { "1" } else { "0" },
        )
        .env("NS_STREAMLINE_TARGET_SR_MODE", &sr_mode)
        .env("NS_STREAMLINE_TARGET_SR_PRESET", sr_preset.as_str())
        .env(
            "NS_STREAMLINE_TARGET_SR_SCALE",
            sr_scale.map(|v| v.to_string()).unwrap_or_default(),
        )
        .env(
            "NS_STREAMLINE_SOURCE_AUTO",
            if (fg || native_nr || graphics_launch)
                && compatibility == target_policy::Compatibility::Verified
            {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "NS_STREAMLINE_TARGET_SR_READY",
            if fg || graphics_launch || (native_nr && sr_mode != "off") {
                "1"
            } else {
                "0"
            },
        )
        .env(
            "NS_STREAMLINE_TARGET_REFLEX_AB",
            if reflex_ab { "1" } else { "0" },
        )
        .env(
            "NS_STREAMLINE_TARGET_FRAME_BUDGET",
            if bounded { "600" } else { "0" },
        )
        .env(
            "NS_STREAMLINE_TARGET_REFERENCE_PARAMS",
            if reference_params { "1" } else { "0" },
        )
        .env(
            "NS_STREAMLINE_TARGET_MOTION",
            if motion_estimate { "1" } else { "0" },
        )
        .env("NS_STREAMLINE_PROBE_FG", "0")
        .env("NS_STREAMLINE_PROBE_SDK_ROUTE", "0")
        .stdout(fs::File::create(session.join("target.stdout.log"))?)
        .stderr(fs::File::create(session.join("target.stderr.log"))?);
    family.configure_command(
        &mut command,
        fg || native_nr || graphics_launch,
        game.as_deref(),
    );
    command.env_remove("NS_EMU_VFG_RUNTIME");
    if let Some(dir) = &vfg_runtime {
        command.env("NS_EMU_VFG_RUNTIME", dir);
    }
    #[cfg(feature = "sdk-bridge")]
    if !xess {
        command
            .env(
                "NS_EMU_FG_SWITCHABLE",
                if fg_switchable { "1" } else { "0" },
            )
            .env(
                "NS_EMU_XESS_HYBRID",
                if hybrid && !fg_switchable { "1" } else { "0" },
            )
            .env("NS_EMU_XESS_FG", if hybrid { "1" } else { "0" })
            .env("NS_EMU_XESS_NATIVE_AA", "0");
        if let Some(dir) = &xess_runtime {
            command
                .env("NS_EMU_XESS_FG_SDK", dir)
                .env("NS_EMU_XESS_FG_AGILITY", dir.join("D3D12"));
        }
    }
    write_json(
        &session.join("target-inputs.json"),
        &json!({"fixed_runtime":fixed_runtime,"runtime_directory":runtime_dest,"sdk_log_directory":sdk_logs,"profile":profile,"compatibility":compatibility.as_str(),"allow_unverified_target":allow_unverified,"layer_sha256":hash(&layer)?,"game":game,"graphics_launch":graphics_launch,"nr_requested":native_nr && !nr_initial_off,"nr_available":native_nr,"nr_performance":nr_performance,"nr_consolidated":nr_consolidated,"nr_inference_scale_percent":nr_inference_scale,"nr_inference_max_edge":nr_inference_max_edge,"input_scale_percent":input_scale,"input_max_edge":input_max_edge,"nr_validation_requested":native_nr && !nr_performance && !graphics_launch,"nr_intensity":nr_intensity,"advanced_settings":advanced,"fg_switchable":fg_switchable,"nr_readback_requested":nr_readback,"nr_files":nr_files,"fg_requested":fg,"sr_mode":sr_mode,"sr_preset":sr_preset,"frame_trace_enabled":std::env::var("NS_STREAMLINE_TRACE_FRAMES").as_deref() != Ok("0"),"sr_input":"auto_native_or_present","sr_scale":sr_scale,"reflex_ab_requested":reflex_ab,"reference_parameters":reference_params,"motion_estimate":motion_estimate,"motion_backend":if motion_estimate {"nvof"} else {"zero"},"frame_budget":if bounded {Some(600)} else {None},"scale_probe":scale_probe,"scale_copy_probe":scale_copy,"scale_replace_probe":scale_replace,"layer_only":!sdk_off,"sdk_off_integration":sdk_off && !fg && !native_nr,"fg_experiment_requested":fg,"child_disable":disable}),
    )?;
    write_json(
        &session.join("target-command.json"),
        &json!({"family":family.as_str(),"arguments":command.get_args().map(|a|a.to_string_lossy().into_owned()).collect::<Vec<_>>(),"graphics_backend_override":if (fg||native_nr||graphics_launch) && family == target_policy::TargetFamily::Ryujinx {Some("Vulkan")} else {None},"presentation_source":if family == target_policy::TargetFamily::Yuzu {"present_image"} else {"verified_native_or_present"}}),
    )?;
    if hash(&executable)? != target_hash {
        return Err("target changed during launch preparation; inspect it again".into());
    }
    // Persist the spawn boundary first. A failed PID-record write must not let
    // the toolbox assume there is no target and reclaim its loaded runtimes.
    write_json(
        &session.join("target-spawning.json"),
        &json!({"requested":true}),
    )?;
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            write_json(
                &session.join("target-exit.json"),
                &json!({"success":false,"code":null,"spawn_error":error.to_string()}),
            )?;
            return Err(error.into());
        }
    };
    write_json(
        &session.join("target-process.json"),
        &json!({"pid":child.id()}),
    )?;
    println!(
        "Target running; close the emulator normally when finished. Evidence: {}",
        session.display()
    );
    let status = child.wait()?;
    write_json(
        &session.join("target-exit.json"),
        &json!({"success":status.success(),"code":status.code(),"fg_requested":fg}),
    )?;
    if graphics_launch {
        write_json(
            &session.join("launch-result.json"),
            &json!({"target_success":status.success(),"target_exit_code":status.code(),"strict_acceptance_run":false,"validation_requested":false,"graphics_launch":true}),
        )?;
        return if status.success() {
            Ok(())
        } else {
            Err("game process failed; inspect target.stderr.log".into())
        };
    }
    if !status.success() && !native_nr {
        return Err("target process failed; inspect evidence".into());
    }
    crate::session_verify::verify(&session)
}

fn launch_backend(args: &[OsString]) -> Result<bool> {
    let mut selected = None;
    let mut flags = args.iter();
    while let Some(flag) = flags.next() {
        if flag != "--backend" {
            continue;
        }
        if selected.is_some() {
            return Err("duplicate backend".into());
        }
        selected = Some(match flags.next().and_then(|v| v.to_str()) {
            Some("nvidia") => false,
            Some("xess") => true,
            _ => return Err("backend must be nvidia or xess".into()),
        });
    }
    Ok(selected.unwrap_or(cfg!(feature = "xess-component")))
}
#[cfg(test)]
mod experiment_arguments {
    use super::*;
    #[test]
    fn unified_launcher_selects_both_backends_and_rejects_ambiguous_arguments() {
        for (flags, expected) in [
            (vec!["--backend", "nvidia"], false),
            (vec!["--backend", "xess"], true),
        ] {
            let args: Vec<_> = flags.into_iter().map(OsString::from).collect();
            assert_eq!(launch_backend(&args).unwrap(), expected);
        }
        for flags in [
            vec!["--backend"],
            vec!["--backend", "other"],
            vec!["--backend", "xess", "--backend", "nvidia"],
        ] {
            let args: Vec<_> = flags.into_iter().map(OsString::from).collect();
            assert!(launch_backend(&args).is_err());
        }
        let args: Vec<_> = ["--backend", "xess", "--fg"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert!(run(&args)
            .unwrap_err()
            .to_string()
            .contains("independent XeSS cannot use NVIDIA"));
        let args: Vec<_> = ["--backend", "xess", "--bounded"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert!(run(&args)
            .unwrap_err()
            .to_string()
            .contains("normal graphics launch cannot include diagnostic"));
    }
    #[test]
    fn scheduling_and_scaling_require_nr_and_bounded_explicit_scale() {
        for (args, message) in [
            (
                vec!["--nr-consolidated"],
                "--nr-consolidated requires --native-nr",
            ),
            (
                vec!["--nr-inference-scale", "75"],
                "--nr-inference-scale requires --native-nr",
            ),
            (
                vec!["--nr-inference-scale", "25"],
                "NR inference scale must be 50..100",
            ),
            (
                vec!["--native-nr", "--nr-readback", "--nr-inference-scale", "50"],
                if cfg!(feature = "native-nr") {
                    "without legacy --nr-readback"
                } else {
                    "native NR requires a native-nr build"
                },
            ),
        ] {
            let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
            let error = run(&args).unwrap_err().to_string();
            assert!(error.contains(message), "{args:?}: {error}");
        }
    }

    #[cfg(feature = "xess-component")]
    #[test]
    fn independent_xess_launch_defaults_to_production_mode() {
        for flags in [vec!["--bounded"], vec!["--graphics-launch", "--bounded"]] {
            let args: Vec<OsString> = flags.into_iter().map(OsString::from).collect();
            let error = run(&args).unwrap_err().to_string();
            assert!(error.contains("normal graphics launch cannot include diagnostic"));
        }
    }
}
