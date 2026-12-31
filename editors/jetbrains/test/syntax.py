"""Compare native PSI and reformatted sources with the pinned compiler."""
import json
import os
from pathlib import Path
import subprocess


def compiler_trees(paths):
    result = subprocess.run(["cargo", "run", "--locked", "--quiet", "-p", "pdx-lsp",
                             "--example", "editor-syntax", "--", *paths],
                            stdout=subprocess.PIPE, text=True, check=True)
    return result.stdout


def prepare_syntax(run):
    cases = sorted(Path(__file__).with_name("syntax").glob("*"))
    cases.extend(sorted(Path("crates/pdx-analysis/tests/fixtures").rglob("*.pdx")))
    cases.append(Path("crates/pdx-lsp/tests/echo.pdx"))
    if extra := os.environ.get("PDXTRA_SYNTAX_ROOT"):
        sources = sorted(Path(extra).rglob("*.pdx"))
        if not sources:
            raise ValueError(f"No .pdx files under {extra}")
        cases.extend(sources)
    (run / "syntax.jsonl").write_text(compiler_trees(cases))
    (run / "formatted").mkdir()


def check_formatting(run):
    rows = (run / "syntax.jsonl").read_text().splitlines()
    originals = [example for row in rows if (example := json.loads(row))["valid"]]
    paths = sorted((run / "formatted").iterdir())
    formatted = compiler_trees(paths).splitlines()
    assert originals and len(formatted) == len(originals), (len(formatted), len(originals))
    for before, row in zip(originals, formatted):
        after = json.loads(row)
        assert after["valid"], (before["file"], after["file"])
        assert before["tokens"] == after["tokens"], (before["file"], after["file"])
        assert [n[0] for n in before["nodes"]] == [n[0] for n in after["nodes"]], (before["file"], after["file"])
    print(f"Reformatted {len(formatted)} valid files twice with identical compiler tokens and structure")
