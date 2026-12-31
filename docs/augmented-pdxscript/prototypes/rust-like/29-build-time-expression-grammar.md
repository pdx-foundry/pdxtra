# Build-time expression grammar

Historical draft. See the [current map](https://linear.app/yeager-j/issue/PDX-1/map-augmented-pdxscript).

## Question

What exact syntax can an author use for build-time expressions, declarations, and calls? Specify how to parse literals, record and list values, ranges, operators and precedence, named arguments, and module paths. Show where a build block or macro call can appear and how the parser enters and leaves an expression inside emitted PDXScript. Use a technology ladder and nested event options to check the grammar, including compatibility with native PDXScript.

## Answer

Use Rust syntax for the supported build-time constructs. Keep augmented PDXScript wherever the author writes game content. [Eleven Seconds Early](echo.pdx) shows both in one source file.

### Where each language applies

| Source position | What the author can write |
| --- | --- |
| Module level | Game items, build blocks, macro calls, declarations and imports |
| Any sequence of script items, including a list of bare values | `build! { ... }` or `path!(...);` to generate zero or more items |
| Build block or macro body | Build-time statements, including `emit { ... }` and calls to other macros |
| Function body | Build-time calculations that return a value. Functions cannot emit items or call macros. |
| Inside `emit` | Augmented PDXScript, including nested build blocks and macro calls. `$(expr)` supplies a complete key, value or bare list item. |

In a `.pdx` file, recognize added constructs by their form at the appropriate position. Native entries such as `build = yes` and `if = { ... }` retain their meaning. A generator cannot supply the right side of `cost = build! { ... }`. Use `cost = $(cost(base, level))` inside an emit block instead.

The opening brace of `emit` enters script. The matching closing brace resumes build-time code. Inside script emitted this way, `$(` starts one build-time expression. Its matching `)` resumes script, even when the expression contains calls, strings or nested parentheses. A registry marker can follow a computed key, as in `$(id): technology`. Construct a whole name before inserting it. Reject partial substitutions such as `prefix_$(level)`. Leave quoted script, comments and native inline math untouched.

Keep native `#` comments, `yes` and `no`, `$FLAG$`, `[[FLAG] ... ]`, `@[ ... ]` and event ids such as `echo.2` in script. A literal `"$(level)"` stays literal. Plain game files never enter build-time syntax.

### Declarations and names

```rust
use common::research::{ladder, scaled_cost};
use common::events as hooks;

pub const LEVELS: int = 3;

pub struct Study {
    label: string,
    tech: id<technology>,
}

fn cost(base: int, level: int) -> int {
    base * level
}

pub macro! study_options(studies: list<Study>) {
    for study in studies {
        emit {
            option = {
                name = $(study.label)
                trigger = { NOT = { has_technology = $(study.tech) } }
                give_tech_option_or_progress_effect = { TECH = $(study.tech) }
            }
        }
    }
}
```

- Declare `struct`, `const`, `fn` and `macro!` at module level. They are private unless marked `pub`. A constant requires a type and initializer. Mutable state is local.
- Give each field and parameter a type. Functions declare a return type after `->` and return a final expression without a semicolon or use `return expr;`. Macros generate items and have no return type.
- Types can name a built-in or a struct by path. Built-in forms include `list<Study>` and `id<technology>`. Defer user-defined generics. Omit `Result`, `Option` and `?` in the first release. Build failures produce diagnostics.
- Use `::` for module paths and `.` for fields. A qualified path starts at a top-level module or an explicitly imported module name. Unqualified build-time names resolve locally, including imports. Game ids remain visible across the project.
- `use` introduces a local name for a module or public declaration. Allow `as` aliases and grouped imports. Reject name collisions, wildcard imports and re-exports. There are no implicit imports. Only `module = ...` includes a module. Imports have no effect on build order, emitted files or the defining module of a macro's private helpers. [Feature-oriented source files and project layout](https://linear.app/yeager-j/issue/PDX-14/feature-oriented-source-files-and-project-layout)

### Statements and calls

```rust
let mut previous: id<technology> = pdx(tech_space_science_1);
for level in 1..=levels {
    let id = pdx($(prefix)_$(level));
    let weight = if level == 1 { 100 } else { 60 };
    emit {
        $(id): technology = {
            prerequisites = { $(previous) }
            cost = $(cost(base, level))
            weight = $(weight)
        }
    }
    previous = id;
}
```

This excerpt shows the changing fields of the ladder. The complete example in [Eleven Seconds Early](echo.pdx) uses a fixed weight. With base cost 2000 it produces the following chain.

| Generated technology | Prerequisite | Cost |
| --- | --- | ---: |
| `tech_echo_1` | `tech_space_science_1` | 2000 |
| `tech_echo_2` | `tech_echo_1` | 4000 |
| `tech_echo_3` | `tech_echo_2` | 6000 |

- Write `let name = expr;` or `let mut name: Type = expr;`. The annotation and `mut` are independent. Only `let mut` permits reassignment. Assignment is a statement.
- Use `for name in expr { ... }` over finite ranges and lists. Allow nested loops. `if`, `else if` and `else` require braced bodies. A conditional used as a value requires a final `else`. No `while` or recursion.
- End imports, constants, local bindings, assignments, explicit returns and parenthesized macro calls with `;`. Braced declarations, build blocks, loops, conditional statements and emit blocks need no terminator.
- A function call takes positional arguments. A macro call takes positional arguments followed by any named arguments, written `name = expr`. Supply each parameter once. Separate parameters, arguments, fields, list elements and grouped imports with commas. Allow a trailing comma.
- A macro can invoke another macro directly or inside `emit`. For example, `ladder!("tech_echo", "Echo Cartography", levels = 3, base = config.base_cost);` emits at its call site. A `study_options!(studies);` call inside an emitted event adds one option per row. Stellaris evaluates each option's trigger in play.

### Expressions

Use `//` line comments in build-time code. Write `true`, `false`, decimal integers such as `2000`, decimal fractions such as `1.5` and double-quoted strings with Rust escapes. A minus sign is a unary operator. In `1..=3` the dots start a range. Bare names in build-time expressions refer to declared names. Write a literal game id as `pdx(tech_space_science_1)`. No backtick literals. Write unusual native spellings directly in script.

Inside `pdx(...)`, combine literal token parts and `$(...)` expressions to form one token, as in `pdx($(prefix)_$(level))`. In an `emit` block, insert the completed token with `$(id)`. A braced `pdx { ... }` expression holds a sequence of script entries. See [PDXScript fragments as build-time values](40-pdxscript-fragments-as-build-time-values.md) for open questions about placement.

Write a list as `[a, b]` and a record as `Study { label: "Trace the signal.", tech: pdx(tech_echo_1) }`. Use `Study { label, tech }` when local names match the fields. Index from zero. An invalid index is a build diagnostic.

Follow [Rust expression precedence](https://doc.rust-lang.org/reference/expressions.html#expression-precedence) for the supported operators. Parentheses override it. The list starts with the strongest operators.

1. Paths, field access, calls and indexing, as in `studies[0].tech`.
2. Unary `!` and `-`.
3. `*`, `/`, `%`.
4. `+`, `-`.
5. `==`, `!=`, `<`, `<=`, `>`, `>=`.
6. `&&`.
7. `||`.
8. `start..end` excludes the end. `start..=end` includes it.

Arithmetic and logical binary operators group left to right. Do not chain comparisons or ranges without parentheses. Use a helper such as `pow(2, level)` for powers. Omit `**`, bitwise operators, compound assignments and the ternary operator.

### Related decisions

[Build-time type rules](30-build-time-type-rules.md) explains how the definition and assignment each check the token `id` above. [Built-in functions for generation](31-built-in-functions-for-generation.md) will specify the signatures of `concat` and the power helper. [Changes to the PDXScript parser](https://linear.app/yeager-j/issue/PDX-35/changes-to-the-pdxscript-parser) covers syntax recognition and recovery in incomplete source.
