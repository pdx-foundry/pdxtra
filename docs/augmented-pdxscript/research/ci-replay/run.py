"""Replay the CI study in a temporary checkout. The default uses made-up inputs."""

import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent
REPO = Path(subprocess.check_output(
    ["git", "rev-parse", "--show-toplevel"], text=True
).strip())
PROJECT = "edf1f76d17d6a1f4cf214ac93e5175b3365a9210"
CONFIG = Path("crates/pdx-rules/cwtools-stellaris-config")
RULES = "9296c55fd21ec9535fdddc3b02cb47a5be4406fc"


def archive(repo, revision, paths, destination):
    destination.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryFile() as stream:
        subprocess.run(["git", "-C", repo, "archive", revision, "--", *paths],
                       stdout=stream, check=True)
        stream.seek(0)
        subprocess.run(["tar", "-xf", "-"], cwd=destination, stdin=stream, check=True)


def replace(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise ValueError(f"Unexpected source in {path} at {old}")
    path.write_text(text.replace(old, new))


def instrument(work):
    archive(REPO, PROJECT, ["Cargo.toml", "Cargo.lock", "crates"], work)
    archive(REPO / CONFIG, RULES, ["config", "script-docs"], work / CONFIG)
    # Git archives have no .git. Retain the embedded rules at the recorded revision.
    build = work / "crates/pdx-rules/build.rs"
    source = build.read_text().replace(", process::Command", "")
    start = source.index("    if !rules.join")
    end = source.index("    let config =", start)
    build.write_text(source[:start] + f'    let revision = "{RULES}";\n'
                     '    println!("cargo:rustc-env=RULE_REVISION={revision}");\n' + source[end:])

    for crate in ["pdx-analysis", "pdx-localization"]:
        path = work / "crates" / crate / "Cargo.toml"
        text = path.read_text()
        if "[dependencies]" not in text:
            text += "\n[dependencies]\n"
        path.write_text(text + 'serde = { version = "1", features = ["derive", "rc"] }\n')
    root = work / "crates/pdx-analysis/src"
    records = {
        "engine.rs": "SavedTarget Facts",
        "localization.rs": "Localization",
        "../../pdx-localization/src/lib.rs": "Layer",
        "registry/variables.rs": "VariableForm",
        "scope.rs": "ScopeSlot ScopeBinding ArgumentScope ScopeType Slot ScriptInput SlotOrigin",
        "signature.rs": ("ArgumentCheck NameTemplate NamePattern NamePart NameScope NameRole "
                         "NameAlternative ScriptSignature ScriptParameter ParameterType Required"),
        "registry/fields/targets/flow.rs": ("Key TargetFlowFacts Body Step Invocation Operand "
                                            "Isolation Op Fire"),
    }
    for name, types in records.items():
        path = root / name
        source = path.read_text()
        for record in types.split():
            decl = r"(?m)^((?:pub(?:\([^)]+\))? )?(?:enum|struct) " + record + r"\b)"
            source, n = re.subn(decl, r"#[derive(serde::Serialize, serde::Deserialize)]\n\1", source)
            if n != 1:
                raise ValueError(record)
        path.write_text(source)
    for file, field in [("scope.rs", "pub source: Option<RuleSource>,"),
                        ("registry/fields/targets/flow.rs", "pub site: Option<Origin>,")]:
        replace(root / file, field, "#[serde(skip)]\n    " + field)
    for file, field in [("scope.rs", "pub slots: std::collections::BTreeMap<ScopeSlot, ScopeBinding>,"),
                        ("signature.rs", "pub scopes: BTreeMap<ScopeSlot, ScopeType>,"),
                        ("signature.rs", "pub commands: BTreeMap<Vec<NamePart>, String>,")]:
        replace(root / file, field, '#[serde(with = "crate::pairs")]\n    ' + field)
    shutil.copyfile(HERE / "pairs.rs", root / "pairs.rs")
    with (root / "lib.rs").open("a") as file:
        file.write("\nmod pairs;\n")

    # The alternative with only script files needs the key index before inference.
    replace(root / "engine.rs", "    pub complete: bool,", """    pub complete: bool,
    #[default]
    #[returns(ref)]
    pub prepared_keys: Option<Arc<crate::Localization>>,""")
    replace(root / "localization.rs", "    let mut keys = Localization::default();", """
    if let Some(keys) = project.prepared_keys(db) {
        return Report { keys: keys.clone(), conflicts: vec![] };
    }
    let mut keys = Localization::default();""")
    corpus = work / "crates/pdx-corpus"
    replace(corpus / "Cargo.toml", "[dependencies]",
            '[dependencies]\npdx-project = { path = "../pdx-project" }')
    shutil.copyfile(HERE / "probe.rs", corpus / "src/probe.rs")
    replace(corpus / "src/main.rs", "fn run() -> Result<bool, String> {", """mod probe;
fn run() -> Result<bool, String> {
    if let Ok(mode) = env::var("CI_PROBE") { return probe::run(&mode); }""")
    cli = work / "crates/pdx-cli/src/main.rs"
    replace(cli, "let db = Database::default();", "let mut db = Database::default();")
    replace(cli, "    let diagnostics = diagnostics(&db, project);", """
    if let Some(path) = std::env::var_os("CI_PROBE_FACTS") {
        use pdx_analysis::Setter;
        let bytes = std::fs::read(path).unwrap();
        let f: pdx_analysis::Facts = serde_json::from_slice(&bytes).unwrap();
        project.set_vanilla(&mut db).to(Some(f.into()));
    }
    let diagnostics = diagnostics(&db, project);""")


def measure(path):
    raw = path.read_bytes()
    print(path.name, "JSON bytes", len(raw), "gzip bytes", len(gzip.compress(raw, 6, mtime=0)))
    for field, value in json.loads(raw).items():
        section = json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()
        print(" ", field, len(section), len(gzip.compress(section, 6, mtime=0)))
        if field == "target_flow":
            ops = [s["op"] for body in value["bodies"] for s in body["steps"]]
            math = sum(isinstance(op, dict) and op.get("Owner", "").startswith("\\[")
                       for op in ops)
            print("  bodies", len(value["bodies"]), "steps", len(ops), "math owners", math)
    return hashlib.sha256(raw).digest()


def cli_test(work, executable):
    home = work / "empty-home"
    home.mkdir()
    mod = work / "mod"
    (mod / "src").mkdir(parents=True)
    (mod / "pdx.toml").touch()
    loc = mod / "localisation/english"
    loc.mkdir(parents=True)
    (loc / "example_l_english.yml").write_text(
        '\ufeffl_english:\n tech_resonance:0 "Resonance"\n tech_resonance_desc:0 "Description"\n',
        encoding="utf-8")
    env = dict(HOME=str(home), STELLARIS_PATH=str(home / "absent"), PDX_RULES_DIR=str(home))
    tech = ("tech_resonance: technology = { area = physics tier = 1 category = { computing } "
            "cost = 2000 weight = 10 prerequisites = { TECH } }")
    for name in ["tech_space_science_1", "tech_space_sciense_1"]:
        (mod / "src/mod.pdx").write_text(tech.replace("TECH", name))
        outputs = []
        for use_facts in [False, True]:
            bad = use_facts and "sciense" in name
            inputs = env.copy()
            if use_facts:
                inputs["CI_PROBE_FACTS"] = str(work / "vanilla.json")
            out = work / f"{name}-{use_facts}"
            for verb in ["check", "build"]:
                args = [executable, verb, "--json"]
                if verb == "build":
                    args.extend(["--out", out])
                result = subprocess.run(args, env=inputs, cwd=mod, capture_output=True)
                actual = [d["code"] for d in json.loads(result.stdout)["diagnostics"]]
                assert result.returncode == int(bad), result.stderr
                assert actual == (["unknown-reference"] if bad else []), actual
                assert out.exists() == (verb == "build" and not bad)
            if not bad:
                script = (out / "common/technology/mod.txt").read_bytes()
                assert name.encode() in script
                outputs.append(script)
        if name == "tech_space_science_1":
            assert outputs[0] == outputs[1]
    print("PASS CLI check, build and rejection without output")


def probe(work, action):
    mutations = {"direct": [], "disk": []}
    phase = None
    with subprocess.Popen([work / "target/release/pdx-corpus"], cwd=work,
                          env=dict(os.environ, CI_PROBE=action),
                          stdout=subprocess.PIPE, text=True) as process:
        for line in process.stdout:
            row = line.rstrip()
            if row.startswith("CHECK "):
                phase = row.split()[2]
            if row.startswith("Mutation "):
                mutations[phase].append(row)
            if row.startswith(("INPUT ", "CHECK ", "LOADER ", "EQUAL ", "PASS ",
                               "LOAD ", "PREPARE ", "Mutations ", "Time ")) or (
                    row.startswith("Mutation ") and not row.endswith("| pass")):
                print(row, flush=True)
        if process.wait():
            raise RuntimeError(f"Corpus runner failed during {action}")
    if action == "mutations":
        assert mutations["direct"] and mutations["direct"] == mutations["disk"], (
            "Mutation outcomes differ")
        print("Identical mutation rows", len(mutations["direct"]))


def run(work, mode):
    instrument(work)
    target = work / "target"
    subprocess.run(["cargo", "build", "--release", "--offline", "-q", "--target-dir", target,
                    "-p", "pdx-corpus", "-p", "pdx-cli"], cwd=work, check=True)
    probe(work, "samples")
    if mode:
        print("Running local corpus comparison", flush=True)
        probe(work, mode)
        sources = [work / "vanilla.json", work / "acot.json"]
        digests = [measure(p) for p in sources]
        probe(work, "prepare")
        assert digests == [hashlib.sha256(p.read_bytes()).digest() for p in sources]
        print("PASS Independent preparation produced identical bytes")
        cli_test(work, target / "release/pdx")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run Python without -O so that assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--corpus", action="store_const", dest="mode", const="all")
    group.add_argument("--mutations", action="store_const", dest="mode", const="mutations")
    with tempfile.TemporaryDirectory(prefix="pdx-ci-probe-") as directory:
        run(Path(directory), parser.parse_args().mode)
