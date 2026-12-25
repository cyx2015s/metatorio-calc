//! Parse and validate before loading game data or writing a report.
use super::{DEFAULT_FACTORIO_EXE, SuiteOptions, SuiteReport, default_seed, unit_scale};
use std::path::{Path, PathBuf};

pub(super) const HELP: &str = "factorio_verify [--factorio-exe PATH] [--out-dir DIR] [--filter SUBSTR,...]
  [--prefill-timeout-ticks N] [--warmup-ticks N] [--window-ticks N] [--sustain-ticks N] [--min-ratio RATE]
  [--map-gen-seed N] [--diagnose] [--trace-inserters] [--free-output] [--compare REPORT]
  [--flow-audit ITEM[@QUALITY],...] Project internal item losses at fixed raw budgets.
    In game, sample inventory every 30 s and track receiver and disposal hands every tick.
    Implies --diagnose. Use --filter to select a matching case.
    A single quoted '*' selects all eligible internal items.
  [--lab-surface] Create a 50x50 main map and lab-generated test surfaces.
    Use for mods that explicitly support lab environments, such as SE.
    The platform tile and the dimensions of each factory are unchanged.
  [--high-throughput] [--skip-factorio] [--skip-cold-start] [--rate-scale FACTOR] [--input-scale FACTOR]
  [--matrix FILE [--mod-directory DIR] [--dump FILE]]
    Compare machines on shared recipes or auto-plan the listed demands.
    Defaults to bundled prototypes and an isolated vanilla + Space Age game.
    Use --skip-factorio for offline checks, optionally with a custom --dump.
    Use --mod-directory for an isolated live modded game. Add --dump to
    reuse a matching context instead of exporting prototypes before the run.
    See docs/blueprint-verification.md.
  [--renewal] Whole factories with fuel, spoilage and material feedback.
  [--recovery] Isolated recycling, coproduct and feedback experiments.
  [--placement-trials N] Number of placement trials. Zero runs structured packers alone.
  [--fixed-beacons] Require exactly the receiver counts chosen by the planner.
  [--input-side any|same|north|east|south|west] Group all item and fluid intakes.
  [--output-side any|same|north|east|south|west] Group all external output belts.
  [--box-output ITEM[@QUALITY]] Store a product in chests. Repeat for more products.
  [--roboport auto|NAME] Require a powered, connected construction network.
  [--layout-seed N] Vary individual-machine placement without changing the map seed.
  [--max-width N] [--max-height N] [--max-extra-machines N] Hard bounds for the clean installation.
By default, hold production until both sides of every external input belt are
blocked for 120 consecutive ticks. Fail after 10800 ticks (32400 with
--high-throughput). The warmup starts
at machine release. Pass --prefill-timeout-ticks 0 to start with empty belts.
Input scaling meters each raw supply from machine release and implies --diagnose.
It defaults to empty belts unless a prefill timeout was explicitly requested.
Rate scaling changes every requested rate before planning and measuring.
--high-throughput selects the optional H01-H06 individual sciences and H07
combined factory (240/s each, legendary equipment and stacked turbo belts).
Use --filter h07_ for the combined factory alone. Prefix a token with = for an exact ID.
--free-output disables pacing for random recovery and competing exports.
Defaults: 64800 warmup, two 7200-tick windows, 95% per target and window.
The optional sustained gate checks the mean of the entire extra interval.
Item feedback loops get their declared startup stock exactly once, before warmup.";

#[derive(Debug)]
pub(super) struct Args {
    pub factorio_exe: PathBuf,
    pub out_dir: PathBuf,
    pub filter: Option<String>,
    pub compare: Option<PathBuf>,
    pub matrix: Option<PathBuf>,
    pub mod_directory: Option<PathBuf>,
    pub dump: Option<PathBuf>,
    pub options: SuiteOptions,
}

impl Default for SuiteOptions {
    fn default() -> Self {
        Self {
            prefill_timeout_ticks: super::prefill::DEFAULT_TIMEOUT,
            warmup_ticks: 64800,
            window_ticks: 7200,
            min_ratio: 0.95,
            sustain_ticks: 0,
            diagnose: false,
            trace_inserters: false,
            flow_audit: vec![],
            map_gen_seed: default_seed(),
            lab_surface: false,
            skip_factorio: false,
            skip_cold_start: false,
            search: Default::default(),
            input_side: Default::default(),
            boxed_outputs: Default::default(),
            output_side: Default::default(),
            roboport: None,
            free_output: false,
            high_throughput: false,
            recovery: false,
            renewal: false,
            rate_scale: unit_scale(),
            input_scale: None,
        }
    }
}

pub(super) fn matches_filter(slug: &str, token: &str) -> bool {
    !token.is_empty()
        && token
            .strip_prefix('=')
            .map_or_else(|| slug.contains(token), |id| id == slug)
}

fn value<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    name: &str,
) -> Result<T, String> {
    let arg = args
        .next()
        .filter(|s| !s.is_empty() && !s.starts_with("--"))
        .ok_or_else(|| format!("missing value for {name}"))?;
    arg.parse()
        .map_err(|_| format!("invalid value for {name}: {arg:?}"))
}

pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut cmd = Args {
        factorio_exe: std::env::var_os("FACTORIO_EXE")
            .map_or_else(|| PathBuf::from(DEFAULT_FACTORIO_EXE), PathBuf::from),
        out_dir: PathBuf::from("target/factorio-verify-run"),
        filter: None,
        compare: None,
        matrix: None,
        mod_directory: None,
        dump: None,
        options: SuiteOptions::default(),
    };
    let options = &mut cmd.options;
    let mut prefill = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--factorio-exe" => cmd.factorio_exe = value(&mut args, &arg)?,
            "--out-dir" => cmd.out_dir = value(&mut args, &arg)?,
            "--matrix" => cmd.matrix = Some(value(&mut args, &arg)?),
            "--mod-directory" => cmd.mod_directory = Some(value(&mut args, &arg)?),
            "--dump" => cmd.dump = Some(value(&mut args, &arg)?),
            "--filter" => cmd.filter = Some(value(&mut args, &arg)?),
            "--compare" => cmd.compare = Some(value(&mut args, &arg)?),
            "--prefill-timeout-ticks" => prefill = Some(value(&mut args, &arg)?),
            "--warmup-ticks" => options.warmup_ticks = value(&mut args, &arg)?,
            "--window-ticks" => options.window_ticks = value(&mut args, &arg)?,
            "--sustain-ticks" => options.sustain_ticks = value(&mut args, &arg)?,
            "--min-ratio" => options.min_ratio = value(&mut args, &arg)?,
            "--map-gen-seed" => options.map_gen_seed = value(&mut args, &arg)?,
            "--lab-surface" => options.lab_surface = true,
            "--rate-scale" => options.rate_scale = value(&mut args, &arg)?,
            "--input-scale" => options.input_scale = Some(value(&mut args, &arg)?),
            "--skip-cold-start" => options.skip_cold_start = true,
            "--skip-factorio" => options.skip_factorio = true,
            "--placement-trials" => options.search.placement_trials = value(&mut args, &arg)?,
            "--fixed-beacons" => options.search.fixed_beacons = true,
            "--input-side" | "--output-side" => {
                let side = value(&mut args, &arg)?;
                let side = serde_json::from_value(serde_json::Value::String(side))
                    .map_err(|_| format!("expected {arg} any|same|north|east|south|west"))?;
                if arg == "--input-side" {
                    options.input_side = side;
                } else {
                    options.output_side = side;
                }
            }
            "--box-output" => {
                let raw = value::<String>(&mut args, &arg)?;
                let items = super::dynamics::selection(&raw)?;
                let [key] = items.as_slice() else {
                    return Err("pass --box-output once per item[@quality]".into());
                };
                if key == "*" {
                    return Err("expected --box-output item[@quality]".into());
                }
                options
                    .boxed_outputs
                    .insert(key.strip_suffix("@normal").unwrap_or(key).to_owned());
            }
            "--roboport" => options.roboport = Some(value(&mut args, &arg)?),
            "--layout-seed" => options.search.seed = value(&mut args, &arg)?,
            "--max-width" => options.search.max_width = Some(value(&mut args, &arg)?),
            "--max-height" => options.search.max_height = Some(value(&mut args, &arg)?),
            "--max-extra-machines" => {
                options.search.max_extra_machines = Some(value(&mut args, &arg)?)
            }
            "--free-output" => options.free_output = true,
            "--recovery" => options.recovery = true,
            "--renewal" => options.renewal = true,
            "--high-throughput" => options.high_throughput = true,
            "--diagnose" => options.diagnose = true,
            "--flow-audit" => {
                if !options.flow_audit.is_empty() {
                    return Err("pass --flow-audit once with comma-separated items".into());
                }
                options.flow_audit =
                    super::dynamics::selection(&value::<String>(&mut args, &arg)?)?;
                options.diagnose = true;
            }
            "--trace-inserters" => options.trace_inserters = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if [
        options.renewal,
        options.recovery,
        options.high_throughput,
        cmd.matrix.is_some(),
    ]
    .into_iter()
    .filter(|&yes| yes)
    .count()
        > 1
    {
        return Err(
            "choose at most one of --renewal, --recovery, --high-throughput or --matrix".into(),
        );
    }
    if cmd.matrix.is_some() {
        if (cmd.dump.is_some() && cmd.mod_directory.is_none() && !options.skip_factorio)
            || (cmd.mod_directory.is_some() && options.skip_factorio)
        {
            return Err("use --dump with --skip-factorio for offline replay, --mod-directory for live verification".into());
        }
    } else if cmd.mod_directory.is_some() || cmd.dump.is_some() {
        return Err("--mod-directory and --dump require --matrix".into());
    }
    if options.search.max_width == Some(0) || options.search.max_height == Some(0) {
        return Err("site dimensions must be positive".into());
    }
    if let Some(timeout) = prefill {
        options.prefill_timeout_ticks = timeout;
    } else if options.input_scale.is_some() {
        // Preserve the original from-zero supply budget for existing callers.
        options.prefill_timeout_ticks = 0;
    } else if options.high_throughput {
        // Stacked input buses with many consumers can store more than
        // three minutes of supply while all assemblers are disabled.
        options.prefill_timeout_ticks = 3 * super::prefill::DEFAULT_TIMEOUT;
    }
    options.diagnose |= options.trace_inserters || options.input_scale.is_some();
    options.validate()?;
    Ok(Some(cmd))
}

/// Read before running the game. Only compare reports that used the
/// same solved demand and supply limits. Older reports lacked options.
pub(super) fn baseline(
    path: &Path,
    output: &Path,
    options: &SuiteOptions,
) -> Result<SuiteReport, String> {
    let input = path
        .canonicalize()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if output.canonicalize().is_ok_and(|out| out == input) {
        return Err(
            "the output report would overwrite the comparison baseline. Use a different --out-dir"
                .into(),
        );
    }
    let file =
        std::fs::File::open(&input).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let report: SuiteReport = serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("invalid comparison report {}: {e}", path.display()))?;
    let old = report.options.as_ref();
    if old.is_some_and(|o| o.high_throughput) != options.high_throughput
        || old.is_some_and(|o| o.recovery) != options.recovery
        || old.is_some_and(|o| o.renewal) != options.renewal
    {
        return Err("cannot compare different scenario suites".into());
    }
    if old.and_then(|o| o.input_scale) != options.input_scale {
        return Err("cannot compare unequal input supply limits".into());
    }
    if old.map_or(1., |o| o.rate_scale) != options.rate_scale {
        return Err("cannot compare unequal demand scales".into());
    }
    if !options.skip_factorio
        && old.is_none_or(|o| !o.skip_factorio)
        && old.is_some_and(|o| o.lab_surface) != options.lab_surface
    {
        return Err("cannot compare live runs with different --lab-surface settings".into());
    }
    if !options.skip_factorio
        && old.is_none_or(|o| !o.skip_factorio)
        && (old.map_or(0, |o| o.prefill_timeout_ticks) > 0) != (options.prefill_timeout_ticks > 0)
    {
        eprintln!(
            "Warning: different belt startup modes. Compare startup effects separately from layout changes."
        );
    }
    if let Some(o) = old
        && !o.skip_factorio
        && !options.skip_factorio
        && (o.warmup_ticks != options.warmup_ticks
            || o.window_ticks != options.window_ticks
            || o.sustain_ticks != options.sustain_ticks
            || o.min_ratio != options.min_ratio
            || o.map_gen_seed != options.map_gen_seed)
    {
        eprintln!(
            "Warning: baseline timing, thresholds or seed differ. Compare the geometry separately from the game measurements."
        );
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cli(s: &str) -> Result<Option<Args>, String> {
        parse(s.split_whitespace().map(str::to_owned))
    }
    #[test]
    fn exact_ids_do_not_select_other_recipes_with_the_same_prefix() {
        assert!(matches_filter("v_craft-refurbish", "v_craft"));
        assert!(!matches_filter("v_craft-refurbish", "=v_craft"));
        assert!(matches_filter("v_craft", "=v_craft"));
        assert!(!matches_filter("v_craft", ""));
    }

    #[test]
    fn box_output_preserves_quality_and_canonicalizes_default_names() {
        let options = cli("--input-side same --output-side east --box-output gear@normal --box-output gear --box-output gear@rare")
            .unwrap().unwrap().options;
        assert_eq!(options.input_side, metatorio_blueprint::InputSide::Same);
        assert_eq!(options.output_side, metatorio_blueprint::InputSide::East);
        assert_eq!(
            options.boxed_outputs,
            ["gear".to_owned(), "gear@rare".to_owned()].into()
        );
    }

    #[test]
    fn malformed_options_return_usage_errors_without_running_a_suite() {
        for s in [
            "--unknown",
            "--placement-trials -1",
            "--max-height 0",
            "--max-width 0",
            "--input-side upwards",
            "--output-side upwards",
            "--box-output",
            "--box-output ore@",
            "--box-output *",
            "--box-output ore,copper",
            "--box-output fluid:water",
            "--roboport",
            "--matrix",
            "--mod-directory mods",
            "--matrix m --dump d",
            "--matrix m --mod-directory mods --skip-factorio",
            "--matrix m --high-throughput --dump d --skip-factorio",
            "--recovery --high-throughput",
            "--recovery --matrix m",
            "--compare",
            "--out-dir --filter s01",
            "--window-ticks -1",
            "--map-gen-seed 3.1",
            "--warmup-ticks 0",
            "--prefill-timeout-ticks -1",
            "--prefill-timeout-ticks 4294967295",
            "--min-ratio NaN",
            "--input-scale 1 --skip-factorio",
            "--lab-surface --skip-factorio",
            "--rate-scale 0",
            "--renewal --matrix cases.json",
            "--renewal --recovery",
            "--renewal --high-throughput",
            "--sustain-ticks inf",
        ] {
            assert!(cli(s).is_err(), "{s}");
        }
        assert!(cli("--help").unwrap().is_none());
    }

    #[test]
    fn lab_surfaces_are_explicit_and_old_reports_keep_their_original_environment() {
        let default = serde_json::to_value(SuiteOptions::default()).unwrap();
        assert!(default.get("lab_surface").is_none());
        let restored: SuiteOptions = serde_json::from_value(default).unwrap();
        assert!(!restored.lab_surface);
        let cmd = cli("--matrix m --mod-directory mods --lab-surface --map-gen-seed 137")
            .unwrap()
            .unwrap();
        assert_eq!(cmd.options.map_gen_seed, 137);
        assert_eq!(
            serde_json::to_value(cmd.options).unwrap()["lab_surface"],
            true
        );
    }

    #[test]
    fn flow_audit_requires_distinct_internal_item_keys() {
        let opt = cli("--flow-audit ore,ore@rare,copper")
            .unwrap()
            .unwrap()
            .options;
        assert!(opt.diagnose && !opt.trace_inserters);
        assert_eq!(
            cli("--flow-audit *").unwrap().unwrap().options.flow_audit,
            ["*"]
        );
        assert!(cli("--flow-audit ore --min-ratio 1.1").is_err());
        assert!(cli("--flow-audit *,ore").is_err());
        assert_eq!(opt.flow_audit, ["copper@normal", "ore@normal", "ore@rare"]);
        for s in [
            "ore,ore@normal",
            "ore@",
            "@rare",
            "ore@@rare",
            "ore,",
            "fluid:water",
            "ore --flow-audit ice",
        ] {
            assert!(cli(&format!("--flow-audit {s}")).is_err(), "{s}");
        }
    }

    #[test]
    fn matrices_can_use_bundled_prototypes_or_an_explicit_environment() {
        for args in [
            "--matrix cases.json",
            "--matrix cases.json --skip-factorio",
            "--matrix cases.json --dump prototypes.json --skip-factorio",
            "--matrix cases.json --mod-directory mods",
            "--matrix cases.json --mod-directory mods --dump context.json",
        ] {
            assert!(cli(args).unwrap().is_some(), "{args}");
        }
    }

    #[test]
    fn belt_prefill_and_empty_start_have_distinct_budgets() {
        let opts = |s| cli(s).unwrap().unwrap().options;
        let cold = opts("--prefill-timeout-ticks 0");
        assert_eq!(cold.prefill_timeout_ticks, 0);
        assert_eq!(
            opts("").prefill_timeout_ticks,
            super::super::prefill::DEFAULT_TIMEOUT
        );
        assert_eq!(opts("--input-scale 1").prefill_timeout_ticks, 0);
        assert_eq!(opts("--high-throughput").prefill_timeout_ticks, 32_400);
        assert_eq!(
            opts("--high-throughput --input-scale 1").prefill_timeout_ticks,
            0
        );
        assert_eq!(
            opts("--prefill-timeout-ticks 0 --high-throughput").prefill_timeout_ticks,
            0
        );
        for s in [
            "--input-scale 1 --prefill-timeout-ticks 4500",
            "--prefill-timeout-ticks 4500 --input-scale 1",
        ] {
            assert_eq!(opts(s).prefill_timeout_ticks, 4500);
        }
        // Do not retroactively attach a prefill to archived measurements.
        let mut old = serde_json::to_value(cold).unwrap();
        old.as_object_mut().unwrap().remove("prefill_timeout_ticks");
        assert_eq!(
            serde_json::from_value::<SuiteOptions>(old)
                .unwrap()
                .prefill_timeout_ticks,
            0
        );
    }

    #[test]
    fn site_constraints_do_not_change_the_map_seed() {
        let opts=cli("--placement-trials 0 --layout-seed 7 --max-width 45 --max-height 23 --max-extra-machines 0").unwrap().unwrap().options;
        assert_eq!(opts.map_gen_seed, default_seed());
        let s = opts.search;
        assert_eq!(
            (
                s.placement_trials,
                s.seed,
                s.max_width,
                s.max_height,
                s.max_extra_machines
            ),
            (0, 7, Some(45), Some(23), Some(0))
        );
    }
    #[test]
    fn scaling_and_tracing_are_independent_of_argument_order() {
        let opt = cli("--input-scale 1 --rate-scale 1.5")
            .unwrap()
            .unwrap()
            .options;
        assert_eq!(opt.input_scale, Some(1.));
        assert_eq!(opt.rate_scale, 1.5);
        assert!(opt.diagnose && !opt.trace_inserters);
        let opt = cli("--trace-inserters --map-gen-seed 13")
            .unwrap()
            .unwrap()
            .options;
        assert!(opt.trace_inserters && opt.diagnose);
        assert_eq!(opt.map_gen_seed, 13);
        assert_eq!(opt.min_ratio, 0.95);
        assert!(!opt.free_output);
        assert!(cli("--free-output").unwrap().unwrap().options.free_output);
    }
}
