# PDXtra

PDXtra is a compiler for Stellaris mods. It checks your mod for errors and
stops the build if it finds any. You can use it with ordinary PDXScript or
write in augmented PDXScript to keep related parts of your mod together.
Either way, players get a standard Stellaris mod.

## Why PDXtra?

Suppose you want to add a technology that can appear in the research draw
only after an empire surveys a system in a nebula.

An on-action fires an event. The event calls a scripted effect that sets
a country flag. The technology checks for that flag. The text players see
goes in a localization file.

Stellaris expects those five pieces in five different folders. With
PDXtra, you can write them all in one `.pdx` file. The compiler puts
each piece where Stellaris expects it.

It also checks that the parts agree. If the survey passes a system to an
event that expects a planet, you'll see the error in your editor. Even if
you miss it there, `pdx build` will fail and leave your last successful
build intact.

## What it looks like

Here's a complete `src/mod.pdx` based on [Hello Galaxy](examples/hello-galaxy/src/mod.pdx).
This version adds a scripted effect that awards the empire 500 physics
research points the first time it hears the hum. The effect also sets
the flag that lets Crystal Resonance Theory enter the research draw.

```pdx
country_flag = hello_galaxy_heard_the_hum

hello_galaxy_tech_resonance_theory: technology = {
    name = "Crystal Resonance Theory"
    desc = "The lattice hums at frequencies we are only beginning to hear."
    icon = tech_rare_crystals
    area = physics
    tier = 2
    category = { particles }
    cost = 2000
    weight = 80
    prerequisites = { tech_space_science_1 }

    weight_modifier = {
        modifier = {
            factor = 0
            NOT = { has_country_flag = hello_galaxy_heard_the_hum }
        }
    }

    modifier = {
        country_unity_produces_mult = 0.5
    }
}

scripted_effect hello_galaxy_study_signal<country>(RESEARCH: int) {
    set_country_flag = hello_galaxy_heard_the_hum
    add_resource = { physics_research = $RESEARCH$ }
}

namespace = hello_galaxy_resonance

country_event = {
    id = hello_galaxy_resonance.1
    title = "The Hum Returns"
    desc = "Deep in the lattice, something answers back."
    from = system
    picture = GFX_evt_physics_research
    is_triggered_only = yes

    trigger = {
        NOT = { has_country_flag = hello_galaxy_heard_the_hum }
        from = { is_inside_nebula = yes }
    }

    immediate = {
        hello_galaxy_study_signal = { RESEARCH = 500 }
    }

    option = {
        name = "Fascinating."
    }
}

on_system_survey = {
    events = { hello_galaxy_resonance.1 }
}
```

The event uses `from` twice. At the top of the event, `from = system`
tells the compiler what the survey must pass to the event. Inside
`trigger`, the `from` block asks Stellaris whether that system is in a
nebula.

Change the declaration to `from = planet` and the build fails. The compiler
points to the event in `on_system_survey`.

> Event 'hello_galaxy_resonance.1' requires planet for FROM, found system.

With `from = system` back in place, PDXtra builds the mod. It removes the
scope declaration from the generated event and keeps the nebula check.

```text
out/
├── common/
│   ├── on_actions/mod.txt
│   ├── scripted_effects/mod.txt
│   └── technology/mod.txt
├── events/mod.txt
├── localisation/english/mod_l_english.yml
└── descriptor.mod
```

## Augmented PDXScript

### Definition types

In ordinary PDXScript, the folder tells Stellaris what you're defining.
In a `.pdx` file, you write the type after the ID.

```pdx
hello_galaxy_tech_resonance_theory: technology = {
    name = "Crystal Resonance Theory"
    desc = "The lattice hums at frequencies we are only beginning to hear."
    icon = tech_rare_crystals
    area = physics
    # ... remaining fields omitted
}
```

PDXtra writes the technology to `common/technology/`. It uses the ID to
generate localization keys for `name` and `desc`, so you can change the
wording without changing the keys.

### Inline localization

In a `.pdx` event, `title = "The Hum Returns"` supplies the English text.
To add a translation, expand the same field.

```pdx
title = {
    english = "The Hum Returns"
    french = "Le bourdonnement revient"
}
```

PDXtra writes `title = hello_galaxy_resonance.1.name` in the event and
puts each translation under that key in its own language file. If you
already have a key, write it without quotes.

### Flag declarations

Hello Galaxy declares the flag that connects the event to the technology.

```pdx
country_flag = hello_galaxy_heard_the_hum
```

The declaration tells PDXtra to check how you use the flag. The scripted
effect still has to set it. If you write `set_planet_flag` by mistake,
the compiler points to the conflicting use and the original declaration.

### Typed scripted effects and triggers

In standard PDXScript, you can't declare parameter types or a required
scope for a scripted effect or trigger. The name `$TECH$` is a hint.
To work out what you can pass to `reward_survey` and where you can call
it, you have to look up the rules for `give_technology`.

```pdx
reward_survey = {
    give_technology = { tech = $TECH$ message = no }
}
```

In augmented PDXScript, you can put both requirements on the first line.

```pdx
scripted_effect reward_survey<country>(TECH: technology) {
    give_technology = { tech = $TECH$ message = no }
}
```

PDXtra enforces both requirements at build time. Call `reward_survey`
inside `capital_scope` and the build fails because the current scope is
a colony. Pass `TECH = civic_technocracy` and the build fails because
a civic isn't a technology.

### Modules

Suppose your mod also adds the ruins of an ancient archive. Only empires
with the Memorialists civic can see the dig site. The excavation and the
nebula survey are independent stories, each with its own events.

A module lets you give each feature its own file. PDXtra starts with
`src/mod.pdx`. Each `module` line here tells it to include another file
in the same folder.

```pdx
# src/mod.pdx

module = resonance
module = ancient_digsite
```

`module = resonance` loads `src/resonance.pdx`. This file holds the survey
events and the technology. We've shortened the names and used `...` to
mark omitted code.

```pdx
# src/resonance.pdx

country_flag = heard_the_call

tech_resonance: technology = { ... }

namespace = resonance
country_event = { id = resonance.1 ... }
country_event = { id = resonance.2 ... }
```

`module = ancient_digsite` loads `src/ancient_digsite.pdx`. The site,
its visibility rule and the events for both stages go here.

```pdx
# src/ancient_digsite.pdx

scripted_trigger allow_ancient_digsite<country>() {
    has_civic = civic_memorialist
}

ancient_digsite: archaeological_site_type = {
    visible = { allow_ancient_digsite = yes }
    ...
}

namespace = dig
fleet_event = { id = dig.1 ... }
fleet_event = { id = dig.2 ... }
```

With both modules included, PDXtra groups the scripts by type and names
each file after its module. Both stories have events, so each gets a file
in `events/`. Only the survey adds a technology, so `common/technology/`
contains just `resonance.txt`.

```text
out/
├── common/
│   ├── archaeological_site_types/
│   │   └── ancient_digsite.txt
│   ├── scripted_triggers/
│   │   └── ancient_digsite.txt
│   └── technology/
│       └── resonance.txt
├── events/
│   ├── ancient_digsite.txt
│   └── resonance.txt
├── localisation/
│   └── english/
│       ├── ancient_digsite_l_english.yml
│       └── resonance_l_english.yml
└── descriptor.mod
```

If the dig site needs more work, you can leave `module = ancient_digsite`
out of `src/mod.pdx`. PDXtra warns that the dig site file is outside the
build and compiles the survey on its own.

## Building and deploying

Run `pdx build` to compile your mod. PDXtra checks your project and writes
the finished mod to `out/`. You can inspect the generated files before
installing anything.

Run `pdx deploy` to build your mod and install it in Stellaris. PDXtra also
creates the `.mod` file that tells the launcher where to find it. Enable
the mod in the launcher once.

During development, run `pdx deploy --watch`. Each time you save a change,
PDXtra rebuilds and deploys your mod. If the build fails, your last
successful deployment stays in place.

## What you get

- **Project checks.** PDXtra checks your mod against your Stellaris
  installation. It can catch a misspelled technology ID, a missing
  translation key or a sprite that points to a missing texture.
- **Dependencies.** List other installed mods in `pdx.toml` by Steam
  Workshop ID or local path. PDXtra checks references to their content
  without copying their files into your mod.
- **Editor support.** In VS Code and JetBrains IDEs, you can see the current
  scope as you type, jump to a definition and find every known use of a flag.

## Using PDXtra with an existing mod

Run `pdx check` in the folder that contains your `descriptor.mod`. It checks
your existing files without changing them. You can keep writing ordinary
PDXScript for the entire mod.

If you want to try augmented PDXScript, write your next feature in
`src/mod.pdx`. PDXtra checks both kinds of files together and copies your
existing mod files into the build unchanged.

## Getting started

PDXtra is in development. To try it from source, install stable Rust and
run these commands from the repository root.

```sh
git submodule update --init
cargo run --bin pdx -- build --project examples/hello-galaxy
```

Open `examples/hello-galaxy/out/` and compare it with the
[source file](examples/hello-galaxy/src/mod.pdx). If you don't have Stellaris
installed, add `--reduced` to the build command to skip checks that need
the game files.

For editor setup, see [VS Code](editors/README.md) or
[JetBrains](editors/jetbrains/README.md).
