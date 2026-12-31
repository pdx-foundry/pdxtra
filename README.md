# PDXtra

PDXtra is a programming language for Stellaris mods. It extends PDXScript
with modules, inline localization and typed parameters for scripted effects
and triggers.

The PDXtra compiler checks your code and turns your `.pdx` files into
ordinary PDXScript and localization files that Stellaris can load. If the
compiler finds an error, the build stops. You can also use the compiler to
check an existing PDXScript mod without rewriting it.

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

```hcl
# You can declare a flag as belonging to a specific scope. This is optional.
country_flag = hello_galaxy_heard_the_hum

# Declare this as a technology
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

# Our enhanced scripted_effect syntax, inspired by function syntax in other languages.
# Declare the scope and any arguments in the definition.
scripted_effect hello_galaxy_study_signal<country>(RESEARCH: int) {
    set_country_flag = hello_galaxy_heard_the_hum
    add_resource = { physics_research = $RESEARCH$ }
}

namespace = hello_galaxy_resonance

the_hum_returns: country_event = {
    id = hello_galaxy_resonance.1
    title = "The Hum Returns"
    desc = "Deep in the lattice, something answers back."
    # You can explicitly set `from`, `fromfrom`, and other scope contracts.
    # Both on_actions and other events are checked against this contract.
    # The build fails if the event's caller provides the wrong scope or doesn't pass one.
    from = system
    picture = GFX_evt_physics_research
    is_triggered_only = yes

    trigger = {
        NOT = { has_country_flag = hello_galaxy_heard_the_hum }
        from = { is_inside_nebula = yes }
    }

    immediate = {
        # It's called like any other scripted effect.
        hello_galaxy_study_signal = { RESEARCH = 500 }
    }

    option = {
        name = "Fascinating."
    }
}

on_system_survey = {
    events = { the_hum_returns }
}
```

The event uses `from` twice. At the top of the event, `from = system`
tells the compiler what the survey must pass to the event. Inside
`trigger`, the `from` block asks Stellaris whether that system is in a
nebula.

Change the declaration to `from = planet` and the build fails. The compiler
points to the event in `on_system_survey`.

> Event 'hello_galaxy_resonance.1' requires planet for FROM, found system.

With `from = system` back in place, the build succeeds. The compiler
removes the scope declaration from the event and keeps the nebula check.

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

## What PDXtra adds to PDXScript

### Definition types

In ordinary PDXScript, the folder tells Stellaris what you're defining.
In PDXtra, you write the type after the ID.

```hcl
hello_galaxy_tech_resonance_theory: technology = {
    name = "Crystal Resonance Theory"
    desc = "The lattice hums at frequencies we are only beginning to hear."
    icon = tech_rare_crystals
    area = physics
    # ... remaining fields omitted
}
```

The compiler writes the technology to `common/technology/`. It uses the ID to
generate localization keys for `name` and `desc`, so you don't have to switch
between different files or manage localization keys when writing your mod.

### Named events

Give an event a name before its type and write its Stellaris ID in the
body. Other modules in the same project can use the name in event calls,
on-action lists and other event references.

```hcl
namespace = resonance

resonance_encounter: country_event = {
    id = resonance.100
    is_triggered_only = yes
    hide_window = yes
}

country_event = {
    id = resonance.101
    is_triggered_only = yes
    hide_window = yes
    immediate = {
        country_event = { id = resonance_encounter }
    }
}
```

The compiler writes `country_event = { id = resonance.100 }` in the caller.
Renaming the event and its references leaves the game ID and localization
keys unchanged. Each name must be unique within the project. Start it
with a letter or underscore, then use letters, digits or underscores.

Ordinary event declarations and direct IDs still work. Use the game ID
in plain `.txt` files. If a script uses the same argument for an event
and a flag, pass separate arguments or use the game ID directly.

### Inline localization

In a `.pdx` event, `title = "The Hum Returns"` supplies the English text.
To add a translation, expand the same field.

```hcl
title = {
    english = "The Hum Returns"
    french = "Le bourdonnement revient"
}
```

The compiler writes `title = hello_galaxy_resonance.1.name` in the event and
puts each translation under that key in its own language file. If you
already have a key, write it without quotes.

### Flag declarations

Hello Galaxy declares the flag that connects the event to the technology.

```hcl
country_flag = hello_galaxy_heard_the_hum
```

The declaration tells the compiler to expect a country flag. The scripted
effect still has to set it. If you write `set_planet_flag` by mistake,
the compiler points to the conflicting use and the original declaration.

### Typed scripted effects and triggers

In standard PDXScript, you can't declare parameter types or a required
scope for a scripted effect or trigger. The name `$TECH$` is a hint.
To work out what you can pass to `reward_survey` and where you can call
it, you have to look up the rules for `give_technology`.

```hcl
reward_survey = {
    give_technology = { tech = $TECH$ message = no }
}
```

In PDXtra, you can put both requirements on the first line.

```hcl
scripted_effect reward_survey<country>(TECH: technology) {
    give_technology = { tech = $TECH$ message = no }
}
```

The compiler enforces both requirements at build time. Call `reward_survey`
inside `capital_scope` and the build fails because the current scope is
a colony. Pass `TECH = civic_technocracy` and the build fails because
a civic isn't a technology.

### Modules

Suppose your mod also adds the ruins of an ancient archive. Only empires
with the Memorialists civic can see the dig site. The excavation and the
nebula survey are independent stories, each with its own events.

A module lets you give each feature its own file. The compiler starts
with `src/mod.pdx`. Each `module` line here tells it to include another
file in the same folder.

```hcl
# src/mod.pdx

module = resonance
module = ancient_digsite
```

`module = resonance` loads `src/resonance.pdx`. This file holds the survey
events and the technology. We've shortened the names and used `...` to
mark omitted code.

```hcl
# src/resonance.pdx

country_flag = heard_the_call

tech_resonance: technology = { ... }

namespace = resonance
country_event = { id = resonance.1 ... }
country_event = { id = resonance.2 ... }
```

`module = ancient_digsite` loads `src/ancient_digsite.pdx`. The site,
its visibility rule and the events for both stages go here.

```hcl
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

With both modules included, the compiler groups scripts by type and names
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
out of `src/mod.pdx`. The compiler warns that the dig site file is outside
the build and compiles the survey on its own.

Of course, the compiler supports much more elaborate module organization.
You can further divide large features into submodules. The contents of each
file and how you organize your mod are entirely up to you!

```text
my-mod/
├── descriptor.mod
├── pdx.toml
├── gfx/
│   └── interface/
│       └── icons/
│           └── technologies/
│               └── tech_resonance.dds
└── src/
    ├── mod.pdx
    ├── resonance.pdx
    ├── resonance/
    │   ├── technologies.pdx
    │   ├── events.pdx
    │   └── effects.pdx
    ├── ancient_digsite.pdx
    ├── ancient_digsite/
    │   ├── triggers.pdx
    │   ├── rewards.pdx
    │   ├── stages.pdx
    │   └── stages/
    │       ├── discovery.pdx
    │       ├── excavation.pdx
    │       └── revelation.pdx
    ├── precursor_crisis.pdx
    └── precursor_crisis/
        ├── ships.pdx
        ├── technologies.pdx
        ├── events.pdx
        └── events/
            ├── awakening.pdx
            ├── invasion.pdx
            ├── diplomacy.pdx
            └── aftermath.pdx
```

## Building and deploying

Run `pdx build` to compile your mod. The compiler checks your project and
writes the finished mod to `out/`. You can inspect the generated files
before installing anything.

Run `pdx deploy` to build your mod and install it in Stellaris. This also
creates the `.mod` file that tells the launcher where to find it. Enable
the mod in the launcher once.

During development, run `pdx deploy --watch` to rebuild and deploy your
mod each time you save a change. If the build fails, your last successful
deployment stays in place.

## What you get

- **Project checks.** The compiler checks your mod against your Stellaris
  installation. It can catch a misspelled technology ID, a missing
  translation key or a sprite that points to a missing texture.
- **Dependencies.** List other installed mods in `pdx.toml` by Steam
  Workshop ID or local path. The compiler checks references to their
  content without copying their files into your mod.
- **Editor support.** In VS Code and JetBrains IDEs, you can see the current
  scope as you type, jump to a definition and find every known use of a flag.

## Using PDXtra with an existing mod

Run `pdx check` in the folder that contains your `descriptor.mod`. It checks
your existing files without changing them. You can keep writing ordinary
PDXScript for the entire mod.

To try PDXtra, write your next feature in `src/mod.pdx`. The compiler
checks PDXtra and PDXScript files together and copies your existing mod
files into the build unchanged.

## Getting started

The PDXtra compiler is in development. To try it from source, install
stable Rust and run these commands from the repository root.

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
