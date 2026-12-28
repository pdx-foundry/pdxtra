use pdx_analysis::Project;
use runner::{Prepared, Report};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MODS: [(&str, &str); 5] = [
    ("1121692237", "Gigastructural Engineering"),
    ("2178603631", "Acquisition of Technology"),
    ("1504307690", "Ancient Cache of Technologies: Override"),
    ("3039370479", "Precursor Selection"),
    (
        "1419304439",
        "Ancient Cache of Technologies (read-only dependency)",
    ),
];

const ANCIENT_CACHE_USERS: [&str; 2] = ["2178603631", "1504307690"];

mod baseline;
mod memory;
mod mutations;
mod runner;

struct Input {
    id: &'static str,
    root: PathBuf,
    identity: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Full,
    BaselineOnly,
    WriteBaseline,
    MutationsOnly,
}

fn main() -> ExitCode {
    let start = std::time::Instant::now();
    let result = run();
    let timing = memory::peak_bytes()
        .map_err(|error| format!("Cannot measure peak memory: {error}"))
        .and_then(|bytes| {
            writeln!(
                io::stdout().lock(),
                "Time {:.3}s | peak memory {bytes} bytes",
                start.elapsed().as_secs_f64()
            )
            .map_err(|error| format!("Cannot print elapsed time: {error}"))
        });
    match result.and_then(|passed| timing.map(|()| passed)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<bool, String> {
    let mut args = env::args_os().skip(1);
    let usage =
        "Usage: pdx-corpus [--baseline-only | --write-baseline | [--mutations-only] [--seed N]]";
    let mut mode = Mode::Full;
    let mut seed = None;
    while let Some(arg) = args.next() {
        match (mode, arg.to_str()) {
            (Mode::Full, Some("--baseline-only")) if seed.is_none() => mode = Mode::BaselineOnly,
            (Mode::Full, Some("--write-baseline")) if seed.is_none() => mode = Mode::WriteBaseline,
            (Mode::Full, Some("--mutations-only")) => mode = Mode::MutationsOnly,
            (Mode::Full | Mode::MutationsOnly, Some("--seed")) if seed.is_none() => {
                seed = Some(
                    args.next()
                        .and_then(|s| s.to_str()?.parse::<u64>().ok())
                        .ok_or(usage)?,
                );
            }
            _ => return Err(usage.into()),
        }
    }
    let write = mode == Mode::WriteBaseline;
    let baselines = mode != Mode::MutationsOnly;
    let scan_input = if baselines {
        baseline::scan_baseline
    } else {
        baseline::load_project
    };
    let mutation_seed =
        matches!(mode, Mode::Full | Mode::MutationsOnly).then_some(seed.unwrap_or(81));

    let inputs = identify(pdx_project::Installation::find().map_err(|e| e.to_string())?)?;
    let dir = env::var_os("PDX_BASELINE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("baselines"));
    if write {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let mut vanilla = None;
    let mut ancient_cache: Option<std::sync::Arc<pdx_analysis::Facts>> = None;
    let dependency = inputs
        .iter()
        .find(|input| input.id == "1419304439")
        .unwrap();
    runner::run(&inputs, mutation_seed, |input, report| {
        report.line(input.identity.clone());
        if input.id == dependency.id {
            if let Some(facts) = &ancient_cache {
                report_assets(report, &facts.inventory, &facts.assets);
            }
            return Ok(None);
        }
        let mut providers = vec![];
        if vanilla.is_some() {
            providers.push(inputs[0].identity.clone());
        }
        let mut dependencies = vec![];
        if ANCIENT_CACHE_USERS.contains(&input.id) {
            providers.push(dependency.identity.clone());
            if ancient_cache.is_none() {
                let scan = baseline::load_project(dependency, report)
                    .map_err(|e| format!("{}: {e}", dependency.id))?;
                let project =
                    Project::builder("src/mod.pdx".into(), scan.files, pdx_rules::bundled())
                        .inventory(scan.inventory)
                        .vanilla(vanilla.clone())
                        .new(&scan.db);
                ancient_cache = Some(pdx_analysis::facts(&scan.db, project).into());
            }
            dependencies.extend(
                ancient_cache
                    .clone()
                    .map(|facts| ("Ancient Cache of Technologies".into(), facts)),
            );
        }
        let mut scan = scan_input(input, report).map_err(|e| format!("{}: {e}", input.id))?;
        let project = Project::builder(
            "src/mod.pdx".into(),
            scan.files.clone(),
            pdx_rules::bundled(),
        )
        .inventory(std::mem::take(&mut scan.inventory))
        .complete(input.id == "vanilla")
        .vanilla(vanilla.clone())
        .dependencies(dependencies)
        .new(&scan.db);
        report_assets(
            report,
            project.inventory(&scan.db),
            pdx_analysis::asset_definitions(&scan.db, project),
        );
        let passed = if baselines {
            baseline::check(input, &dir, providers, write, &mut scan, project)
                .map_err(|e| format!("{}: {e}", input.id))?
        } else {
            // The baseline pass normally warms this same read-only revision.
            pdx_analysis::parallel_diagnostics(&scan.db, project);
            true
        };
        if input.id == "vanilla" {
            if baselines {
                for (kind, [required, optional, unmarked]) in
                    pdx_analysis::missing_localization_counts(&scan.db, project)
                {
                    report.line(format!(
                        "Missing localization {kind} | required {required} | optional {optional} | unmarked {unmarked}"
                    ));
                }
            }
            pdx_analysis::definitions(&scan.db, project);
            let start = std::time::Instant::now();
            vanilla = Some(pdx_analysis::facts(&scan.db, project).into());
            report.line(format!(
                "Time extracting vanilla facts | {:.3}s",
                start.elapsed().as_secs_f64()
            ));
        }
        Ok(Some(Prepared {
            db: scan.db,
            project,
            passed,
        }))
    })
}

fn report_assets(
    report: &Report,
    inventory: &pdx_analysis::FileInventory,
    assets: &pdx_analysis::Assets,
) {
    let relationships: usize = assets
        .values()
        .flat_map(|ids| ids.values().flatten())
        .map(|asset| asset.relationships.len())
        .sum();
    report.line(format!(
        "File inventory | {} files",
        inventory.file_paths().len()
    ));
    for (name, kind) in &pdx_rules::bundled().kinds {
        if pdx_analysis::is_asset_kind(kind) {
            let count: usize = assets
                .get(name)
                .into_iter()
                .flat_map(|ids| ids.values())
                .map(Vec::len)
                .sum();
            report.line(format!("Asset definitions {name} {count}"));
        }
    }
    report.line(format!("Asset relationships {relationships}"));
}

fn identify(installation: pdx_project::Installation) -> Result<Vec<Input>, String> {
    let game = installation.root;
    let version = installation.label;
    let mut inputs = vec![Input {
        id: "vanilla",
        root: game.clone(),
        identity: format!("Stellaris {version}"),
    }];
    let game = std::path::absolute(&game)
        .map_err(|e| format!("Cannot locate Stellaris at {}: {e}", game.display()))?;
    let steamapps = game.ancestors().nth(2).ok_or_else(|| {
        format!(
            "Cannot locate Steam library for Stellaris at {}",
            game.display()
        )
    })?;
    let workshop = steamapps.join("workshop");
    let acf = workshop.join("appworkshop_281990.acf");
    let content = workshop.join("content/281990");
    for (id, name) in MODS {
        let dir = content.join(id);
        if !dir.is_dir() {
            return Err(format!("Missing {name} at {}", dir.display()));
        }
    }
    let installed = manifests(&acf).map_err(|e| {
        format!(
            "Cannot read Stellaris Workshop manifests at {}: {e}",
            acf.display()
        )
    })?;
    for (id, name) in MODS {
        let descriptor = content.join(id).join("descriptor.mod");
        let source = read(name, &descriptor)?;
        let version = source
            .trim_start_matches('\u{feff}')
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once('=')?;
                if key.trim() != "version" {
                    return None;
                }
                value
                    .split('#')
                    .next()
                    .map(|v| v.trim().trim_matches('"'))
                    .filter(|v| !v.is_empty())
            })
            .ok_or_else(|| format!("Missing {name} version at {}", descriptor.display()))?;
        let manifest = installed
            .get(id)
            .ok_or_else(|| format!("Missing {name} manifest for {id} at {}", acf.display()))?;
        inputs.push(Input {
            id,
            root: content.join(id),
            identity: format!("{name} | Workshop {id} | manifest {manifest} | version {version}"),
        });
    }
    Ok(inputs)
}

fn read(name: &str, path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("Cannot read {name} at {}: {e}", path.display()))
}

// Steam writes one key or pair per line. Ignore WorkshopItemDetails, which
// can describe a newer download, and never retain unrelated account fields.
fn manifests(path: &Path) -> io::Result<HashMap<&'static str, u64>> {
    let mut result = HashMap::new();
    let mut depth = 0usize;
    let mut installed = false;
    let mut item = None;
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        match line.trim() {
            "{" => depth += 1,
            "}" => {
                depth = depth.saturating_sub(1);
                if depth < 3 {
                    item = None;
                }
                if depth < 2 {
                    installed = false;
                }
            }
            key if depth == 1 => installed = key == "\"WorkshopItemsInstalled\"",
            key if installed && depth == 2 => {
                item = MODS
                    .iter()
                    .map(|&(id, _)| id)
                    .find(|&id| key.trim_matches('"') == id);
            }
            pair if depth == 3 => {
                if let Some(id) = item
                    && let Some(value) = pair.strip_prefix("\"manifest\"")
                    && let Ok(manifest) = value.trim().trim_matches('"').parse()
                {
                    result.insert(id, manifest);
                }
            }
            _ => {}
        }
    }
    Ok(result)
}
