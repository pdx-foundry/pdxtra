use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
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

fn main() -> ExitCode {
    match game_path().and_then(identify) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn game_path() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("STELLARIS_PATH") {
        return Ok(PathBuf::from(path));
    }
    #[cfg(windows)]
    let steam = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
        .join("Steam");
    #[cfg(not(windows))]
    let steam = {
        let home = env::home_dir().ok_or("Cannot locate Steam. Set STELLARIS_PATH.")?;
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Steam")
        } else {
            home.join(".local/share/Steam")
        }
    };
    Ok(steam.join("steamapps/common/Stellaris"))
}

fn identify(game: PathBuf) -> Result<String, String> {
    let launcher = game.join("launcher-settings.json");
    let settings: serde_json::Value = serde_json::from_str(&read("Stellaris", &launcher)?)
        .map_err(|_| format!("Invalid Stellaris settings at {}", launcher.display()))?;
    let version = settings["version"]
        .as_str()
        .filter(|v| v.contains('(') && v.ends_with(')'))
        .ok_or_else(|| {
            format!(
                "Missing Stellaris version or checksum at {}",
                launcher.display()
            )
        })?;
    let mut report = format!("Stellaris {version}");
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
        report.push_str(&format!(
            "\n{name} | Workshop {id} | manifest {manifest} | version {version}"
        ));
    }
    Ok(report)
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
