"""Build a disposable mod and record the checked standalone UTF-16 answers."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "crates/pdx-lsp/tests"))
import editor_project
from sessions import SavedProject


def prepare(run, layout):
    session = SavedProject()
    session.use_project(run / "mod")
    try:
        files = editor_project.prepare(session.root, layout == "mixed")
        answers = session.editor_answers(layout == "mixed", "utf-16")
        (run / "expected.json").write_text(json.dumps(answers))
        return list(files)
    finally:
        session.doCleanups()


if __name__ == "__main__":
    prepare(Path(sys.argv[1]).resolve(), sys.argv[2])
