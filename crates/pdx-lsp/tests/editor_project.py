"""Authored inputs shared by the stdio, VS Code and IntelliJ IDEA tests."""
from pathlib import Path


def prepare(root, mixed):
    game = root.parent / "game"
    (game / "common/technology").mkdir(parents=True, exist_ok=True)
    (game / "launcher-settings.json").write_text('{"version":"Test v4.6.2 (0abc)"}')
    (game / "common/technology/game.txt").write_text("tech_space_science_1 = {}")
    for folder, name in [("tier", "2"), ("category", "particles")]:
        path = game / "common/technology" / folder
        path.mkdir(exist_ok=True)
        (path / "test.txt").write_text(name + " = {}")
    technology = "src/resonance/technologies.pdx" if mixed else "common/technology/technologies.txt"
    caller = "src/resonance/events.pdx" if mixed else "events/caller.txt"
    kind = ": technology" if mixed else ""
    files = {
        technology: f"tech_resonance{kind} = {{ weight = 1 cost = 1 area = physics tier = 2 category = {{ particles }} }}",
        caller: 'country_event = { id = probe.1 picture = GFX_base desc = "🌍" title = title_key '
                'immediate = { country_event = { id = legacy.1 } capital_scope = { owner = { } } } }',
        "events/legacy.txt": 'country_event = { id = legacy.1 picture = GFX_base desc = "🌍" title = title_key '
                             'trigger = { has_technology = tech_resonance } }',
        "interface/probe.gfx": 'spriteTypes = { spriteType = { name = "GFX_base" } '
                               'spriteType = { name = "GFX_new" parent = "GFX_base" } }',
        "localisation/test_l_english.yml": '\ufeffl_english:\n title_key:0 "Échos 🌍"\n tech_resonance:0 "Probe"\n tech_resonance_desc:0 "Test"\n 🌍:0 "Test"',
    }
    if mixed:
        files["src/mod.pdx"] = "module = resonance"
        files["src/resonance.pdx"] = "module = events\nmodule = technologies"
        files[caller] += "\n" + Path(__file__).with_name("echo.pdx").read_text().rstrip()
        files["events/legacy.txt"] += "\ncountry_event = { id = echo.2 hide_window = yes is_triggered_only = yes }"
    changed = files[caller].replace("capital_scope", "root").replace("title_key", "tech_resonance_desc")
    changed = changed.replace("from = system", "from = country")
    (root.parent / "changed.txt").write_bytes((changed + "\n").replace("\n", "\r\n").encode())
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes((text + "\n").replace("\n", "\r\n").encode())
    (root / "descriptor.mod").write_text('name = "Resonance"')
    return files
