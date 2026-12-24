# A lossless tree for PDXScript

**Proposal for [PDX-51](https://linear.app/yeager-j/issue/PDX-51).** Give the compiler and editor one syntax tree per source file. A syntax error leaves a tree and a diagnostic. The editor can still find `tier` while the author is typing the value of `cost`.

[Run the prototype](#run-the-prototype) · [See the trees](#tree-dumps) · [Review the interface decisions](#existing-interfaces)

## Parse once, keep the spelling

Add this interface to `pdxscript::script` as part of [the shared engine](https://linear.app/yeager-j/issue/PDX-25). The Rust signatures below sketch the proposed interface.

```rust
enum Mode { Plain, Augmented }

fn parse_syntax(source: &str, mode: Mode) -> Parse { /* ... */ }

struct Parse {
    mode: Mode,
    green: rowan::GreenNode,
    diagnostics: Vec<SyntaxDiagnostic>,
}
```

The caller passes `Plain` for game scripts and hand-written mod files, and `Augmented` for `.pdx` modules. File loading, encoding checks and paths stay with the caller. Accept UTF-8 including a leading byte order mark (BOM). Check that the length fits Rowan's 32-bit byte offsets before parsing. Include the mode in the file's parse cache key.

Store the immutable green tree. `Parse::syntax()` gives a local `SyntaxNode<Script>` view with parents and ranges. Use one `Kind` enum for nodes and tokens in both modes.

Concatenating the leaves must give the **original UTF-8 bytes**, even after recovery. Every token is a nonempty, unmodified input slice. Its half-open range begins at the previous token's end. The first starts at zero, the last ends at the file length. Empty input gives an empty `Root`. Diagnostics and missing nodes own no bytes.

### Native tokens and nodes

Follow the [pinned parser's grammar](https://github.com/pdx-foundry/pdxscript-rs/blob/259170dd1e52a74bec2b955c67ced4ca8a751881/GRAMMAR.md). Both modes use the same native rules.

| Tokens | Bytes they own |
| --- | --- |
| `Bom`, `Whitespace`, `Semicolon`, `Comment` | A BOM at offset zero only, runs of script whitespace including original line endings, each `;`, and `#` through the end of the comment. Keep the line ending separate. A later U+FEFF is text. |
| `Word`, `Quoted` | A whole bare spelling or a whole quoted string, including quotes and escapes. Keep signs, zeros, dates, variable names, dots, pipes and native colons. |
| `NativeMath` | The whole `@[ ... ]` or deferred `@\[ ... ]`, including delimiters. |
| `Operator`, `LBrace`, `RBrace` | One of `=`, `!=`, `<`, `<=`, `>`, `>=`, or one brace. Keep the exact operator spelling. |
| `RegionOpen`, `RegionEnd`, `RawText` | A conditional opener such as `[[!FLAG]`, its closing `]`, and the verbatim body when it must stay opaque. |
| `Unknown` | Text the lexer cannot classify. Never skip a bad byte. |

* `Root` and `Block` contain ordered items. A block owns its braces. An item can be an `Entry`, a bare `Scalar`, an anonymous `Block`, a conditional region or an `Error`. Allow duplicates and mixed items. In `actions = { { a = yes } { a = no } }`, both anonymous blocks are direct children of the outer block.
* `Entry` contains `Key`, an optional marker or cast, an operator token and a value. A native `Key` wraps one `Scalar` containing a word or quoted token. A value can be a `Scalar` (also accepts native math), `Block` or `HeadedBlock`. Only in value position does a word followed by a same-line block make a `HeadedBlock`, as in `color = hsv { 0.5 1 1 }`. Leave numeric and Boolean classification to consumers.
* A `Region` owns its opener, ordered items and end. Find the end textually, respecting nested regions, quotes, comments and native math. Braces can cross native substitution boundaries. If a region body cannot parse as items without syntax failure or brace repair, discard that tentative parse and its diagnostics, and use `RawRegion` with the same delimiters and a single `RawText` body. A depth failure stays a failure.
* Whitespace, comments, semicolons and the BOM are **trivia**. Look past them without dropping them. The smallest node spanning both adjacent parts owns intervening trivia. Between items it belongs to the enclosing body. A comment after an entry never extends the entry's range. Inside a quoted, math or raw token, comment-like text is data.

## What changes in augmented mode

Recognize a form by its position and spelling. Never ask whether a name is bound, a registry exists or a scope is legal. First scan a native word. Split it into smaller leaves only when an added production matches. Keep one copy of each byte.

1. **At the start of an item**, a nonempty unquoted key with an attached final single `:`, at least one trivia token, a bare kind name and `=` gives a `RegistryMarker`. The key ends before the colon. The marker holds `Colon`, the intervening trivia and `Name`. An interpolated key works the same way. An unknown kind is still a marker. In plain mode, `tech_x: technology = { }` is the bare word `tech_x:` followed by an entry named `technology`.
2. **An internal colon stays in the word.** `event_target:probe` is one scalar in a key or value, as are `tech_x:technology` and `value:foo|arg|bar|`. A quoted colon stays quoted. `::` is a path separator only in a compiler path. A following `path! =` selects a labelled call, so `tech_x: ladder! = { }` has a label and no registry marker.
3. **A cast needs the full head** `key as name = {`. The separate word `as` becomes `As` inside a `ScopeCast` with its `Name`. The key `as = 1` and the value `action.1.as` keep their native spelling.
4. **Finish a pending native value first.** In `name = token: tier = 2`, the value of `name` is `token:`. The next entry is `tier`. Trying the marker rule while looking for a value would lose valid script.

Bare items make some spellings ambiguous. The augmented tree records the full head even before placement is known. Only a game definition uses a registry marker. If a native mixed body admits a bare word ending in `:` followed by an entry, analysis must read the key and attached colon as that bare word and the kind name as the next key. Apply the same rule to a cast where the native body accepts two bare words and an entry. The ranges retain both readings without duplicating tokens. Plain files always use their native reading.

### The rest of the grammar

Reserve the following shapes for [build-time syntax](https://linear.app/yeager-j/issue/PDX-30). Later tickets add productions to the same item, value, name and expression positions. Braces always preserve the written order.

| Position | Nodes and delimiters |
| --- | --- |
| Module | `MacroDecl` and `TypeDecl` with optional `pub`, a `Name` and a body. A type body has `FieldDecl` children with `name: type`. Read `module = …` and `output_name = …` as typed views of native entries at module level. Keep `inline_script = …` native. |
| Signature | `ParamList` in parentheses contains `Param` nodes with a `Variable`, optional `:` and `Type`, and optional `=` and default value. A `Type` contains a `Path` and optional `TypeArgs`. Split `::` only in paths. Consume one `>` per nested list in `entries<token, entries<resource, float>>`. Parameters and type arguments allow trailing commas. |
| Call | `Call` contains an optional `Label` (token or reference followed by `:`), a fixed `Path`, `!`, `=` and a single value or `Arguments`. Each `Argument` has a literal name, `=` and value. Allow expansion inside a collection value. Keep argument names fixed. |
| Item in a module, block or list | `For` has one or two `Binding` nodes (variable or `_`), `in`, a collection block, reference or `Range` with `..` or `..=`, then a body. `If` has `Branch` nodes for `if!`, `else_if!` and optional `else!`. `Break` and `Continue` keep their bangs. Calls, loops and conditions produce whole items. Reject `cost = if! …`. |
| Value or standalone item | A whole `$name` or `$name.field` gives a `Reference` with `Dollar`, `Name` and zero or more `Field` children (`Dot`, `Name`). `$config.base_cost` is a reference. `config.base_cost` remains a literal. `$AMOUNT$`, `$AMOUNT\|1$`, `prefix_$ID$` and `$tech_space_science_1$` stay native. |
| Expression | Use the same `Scalar`, `Reference`, `UnaryExpr`, `BinaryExpr` and `ParenExpr` shapes in conditions, loop bounds, interpolations and arguments. Require parentheses around compound script values. Follow [the operator precedence](https://linear.app/yeager-j/issue/PDX-32), including right-associative `**`. |
| Key, token or quoted string | `InterpolatedToken` interleaves literal `Word` pieces and `Interpolation` nodes. `InterpolatedString` also owns both quotes and literal string chunks. Each interpolation owns `InterpStart` (`!{`), an expression and `RBrace`. Preserve `\!{` as literal text. In quotes, `$level` stays literal and `!{$level}` interpolates. Ignore substitutions in comments. |

Keep punctuation as leaves. In these productions add `LParen`, `RParen`, `Comma`, `Bang`, `PathSep`, `LAngle`, `RAngle`, `RangeOp`, `Quote`, `StringChunk` and expression operator tokens such as `Star`. Recognize keywords only in their productions. Ordinary blocks still use whitespace as a separator. Allow trivia between tokens in expressions.

A macro, loop or branch body reuses `Block`. [Script arguments](https://linear.app/yeager-j/issue/PDX-40) need no new brace syntax. Preserve a standalone `$action` as one reference. Analysis decides whether it supplies a list element or inserts script at that use. Analysis also checks names, types, placement and loop control, then expands selected items in source order. Parsing never runs an expression or reparses generated text.

## Recovery

Keep an explicit stack of open bodies. Each step consumes input or finishes a pending construct. For missing syntax, put an empty node at the insertion point. For unexpected text, put the original tokens in `Error`. Record each recovery separately with a code and original byte range. The caller adds the file identity and renders the message.

| Case | Action and diagnostic |
| --- | --- |
| [Missing value](#missing-value) | After an operator, look past trivia. At end of input, a closing brace, or a possible key immediately followed by an operator, finish the entry with `MissingValue`. Mark the pending operator once. Leave the trivia and next item for the body. A newline alone never ends a value. |
| [Missing closing brace](#missing-closing-brace) | At end of input, close each open block from the inside out with `MissingRBrace`. Report `unclosed-at-eof` on the owning key or the anonymous opening brace. `tech_b` is still an entry inside `tech_a`. Indentation cannot reliably tell us which brace is missing. |
| [Stray closing brace](#stray-closing-brace) | With no matching open block, consume just the `}` under `Error`. Report `stray-closing-brace` on that byte and resume at the same depth. |
| Missing assignment | Preserve the [current repair](https://github.com/pdx-foundry/pdxscript-rs/blob/259170dd1e52a74bec2b955c67ced4ca8a751881/src/script/tape.rs). For a key and `{` on one line, repair at file level, or inside a body only if its first item starts with a key and operator. Use `MissingOperator` and report `operator-less-entry` on the key. Nested `rgb { 1 2 3 }` stays two bare items. |
| Incomplete marker | In augmented item position, recover `tech_x: = { }` with `MissingName` after the separated colon, or `tech_x: technology { }` with `MissingOperator` after the kind. Report one diagnostic on the colon or kind respectively. Keep the block and any following entries. |
| Other malformed input | Consume unexpected tokens up to the next item or matching delimiter. For an unterminated quote, math token or region, retain the unmatched source through end of input in `Error` and mark the opener. Quoted strings can span lines. |

Count blocks and conditional bodies together. Keep the limit of 1,000. On overflow, report `nesting-limit`, preserve the unread bytes in an error node and unwind without recursive descent. Use explicit stacks for construction and projection. Never convert a depth error to a raw region.

## Finding an entry

Expose typed views over Rowan nodes. `Root::cast`, `Block::cast` and `Entry::cast` check the node kind and wrap the handle. `items()` visits immediate items in source order. `entries()` filters that sequence without descending or merging equal keys. `Key`, `RegistryMarker`, `ScopeCast` and the variants of `Value` expose their underlying syntax and byte ranges.

```rust
for entry in block.entries() {
    let key = entry.key();              // Option<Key>
    let op = entry.operator();          // Option<OperatorToken>
    let value = entry.value();          // Option<Value>
    let range = entry.syntax().text_range();
    // A missing value leaves the key and operator available.
}
```

Read the operator and optional marker or cast from direct children. Skip trivia and recovery nodes in typed accessors. Return `None` for an absent part. Keep the original tokens available through `children_with_tokens()`. To find the entry at the cursor, call `token_at_offset`, choose the token on the desired side of a boundary and walk its ancestors to the first `Entry`. Save a file, revision, kind and range for later lookup in that snapshot. Resolve again after edits.

## Existing interfaces

Keep all four public interfaces. Retire the independent game-script parser after comparison with the pinned version. Only one implementation should decide the grammar and repairs.

| Interface | Decision |
| --- | --- |
| `script::parse_tape(source, file)` | Project the **plain** tree to the existing tape. Borrow the caller's source. Keep spans, line numbers, linked delimiter indices, region forms and repair order. Omit trivia, skip stray braces, project a missing final brace as an empty close and the documented missing assignment as `=`. Other failures still return `SyntaxError`, preserving lexical error precedence and the nesting error kind. |
| `script::parse(source, file)` | Keep the owned `Document` and its existing builder over that tape. Preserve scalar classification, canonical number text, quoting, duplicates, locations and repair diagnostics. Offer the same projection from an existing plain parse so callers can reuse it. Augmented syntax must go through analysis and expansion first. |
| `script::serialize(items)` | Keep the canonical writer and its validity checks on owned items. Use `parse.syntax().text()` for byte-for-byte source recovery. Canonical serialization can change whitespace and number spellings. |
| `cwt` | Keep the independent rule parser and its annotation handling unchanged. Its operators and significant comments follow another grammar. |

[PDX-55](https://linear.app/yeager-j/issue/PDX-55) builds the plain tree, [PDX-57](https://linear.app/yeager-j/issue/PDX-57) adds recovery and [PDX-59](https://linear.app/yeager-j/issue/PDX-59) adds the marker. Keep the old revision as an independent oracle for the frozen inputs and [corpus comparison](https://linear.app/yeager-j/issue/PDX-58). Compare accepted documents and repairs as well as the new tree's bytes. Comparing two projections of the same new parser would miss grammar regressions.

## Run the prototype

This standalone Rust experiment exercises the eleven examples below. It implements a subset of the design, including reference interpolation in unquoted tokens and a parenthesized product of two references. Headers, conditional regions, other recovery rules, the full build-time grammar, legacy conversions and typed wrappers are outside the prototype. The real-file check tests byte preservation only.

Run from this directory with stable Rust. The tests use synthetic input and check the printed trees against this document.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo run --locked
```

Set `STELLARIS_PATH` to the local Stellaris directory. With file arguments the command reads each file as UTF-8, parses in plain mode and compares the tree text with the input bytes. A read error or mismatch fails the command. It writes no game files.

```sh
cargo run --locked -- \
  "$STELLARIS_PATH/common/technology/00_phys_tech.txt" \
  "$STELLARIS_PATH/events/biogenesis_events.txt" \
  "$STELLARIS_PATH/common/scripted_effects/nomads_effects.txt"
```

Local run on Stellaris Corona Borealis v4.6.1 (25d2)

| File | Input bytes | Tree text |
| --- | ---: | --- |
| `common/technology/00_phys_tech.txt` | 51,120 | Identical |
| `events/biogenesis_events.txt` | 206,920 | Identical |
| `common/scripted_effects/nomads_effects.txt` | 163,690 | Identical |

## Tree dumps

These are the prototype's augmented-mode trees. Indentation shows children. Each `@start..end` is a half-open byte range. Leaves show their complete text. A line starting with `!` is a diagnostic. The example inputs end at the last visible character.

### Registry marker

```pdx
tech_x: technology = { cost = 2000 }        # registry marker
```

```text
Root@0..61
  Entry@0..36
    Key@0..6
      Scalar@0..6
        Word@0..6 "tech_x"
    RegistryMarker@6..18
      Colon@6..7 ":"
      Whitespace@7..8 " "
      Name@8..18 "technology"
    Whitespace@18..19 " "
    Operator@19..20 "="
    Whitespace@20..21 " "
    Block@21..36
      LBrace@21..22 "{"
      Whitespace@22..23 " "
      Entry@23..34
        Key@23..27
          Scalar@23..27
            Word@23..27 "cost"
        Whitespace@27..28 " "
        Operator@28..29 "="
        Whitespace@29..30 " "
        Scalar@30..34
          Word@30..34 "2000"
      Whitespace@34..35 " "
      RBrace@35..36 "}"
  Whitespace@36..44 "        "
  Comment@44..61 "# registry marker"
```

### Scope cast

```pdx
from as country = { is_nomadic = no }       # scope cast
```

```text
Root@0..56
  Entry@0..37
    Key@0..4
      Scalar@0..4
        Word@0..4 "from"
    Whitespace@4..5 " "
    ScopeCast@5..15
      As@5..7 "as"
      Whitespace@7..8 " "
      Name@8..15 "country"
    Whitespace@15..16 " "
    Operator@16..17 "="
    Whitespace@17..18 " "
    Block@18..37
      LBrace@18..19 "{"
      Whitespace@19..20 " "
      Entry@20..35
        Key@20..30
          Scalar@20..30
            Word@20..30 "is_nomadic"
        Whitespace@30..31 " "
        Operator@31..32 "="
        Whitespace@32..33 " "
        Scalar@33..35
          Word@33..35 "no"
      Whitespace@35..36 " "
      RBrace@36..37 "}"
  Whitespace@37..44 "       "
  Comment@44..56 "# scope cast"
```

### Constructed key

```pdx
!{$ID}_!{$level}: technology = { }          # interpolation in a key
```

```text
Root@0..68
  Entry@0..34
    Key@0..16
      InterpolatedToken@0..16
        Interpolation@0..6
          InterpStart@0..2 "!{"
          Reference@2..5
            Dollar@2..3 "$"
            Name@3..5 "ID"
          RBrace@5..6 "}"
        Word@6..7 "_"
        Interpolation@7..16
          InterpStart@7..9 "!{"
          Reference@9..15
            Dollar@9..10 "$"
            Name@10..15 "level"
          RBrace@15..16 "}"
    RegistryMarker@16..28
      Colon@16..17 ":"
      Whitespace@17..18 " "
      Name@18..28 "technology"
    Whitespace@28..29 " "
    Operator@29..30 "="
    Whitespace@30..31 " "
    Block@31..34
      LBrace@31..32 "{"
      Whitespace@32..33 " "
      RBrace@33..34 "}"
  Whitespace@34..44 "          "
  Comment@44..68 "# interpolation in a key"
```

### Product

```pdx
cost = ($base_cost * $level)                # build-time expression
```

```text
Root@0..67
  Entry@0..28
    Key@0..4
      Scalar@0..4
        Word@0..4 "cost"
    Whitespace@4..5 " "
    Operator@5..6 "="
    Whitespace@6..7 " "
    ParenExpr@7..28
      LParen@7..8 "("
      BinaryExpr@8..27
        Reference@8..18
          Dollar@8..9 "$"
          Name@9..18 "base_cost"
        Whitespace@18..19 " "
        Star@19..20 "*"
        Whitespace@20..21 " "
        Reference@21..27
          Dollar@21..22 "$"
          Name@22..27 "level"
      RParen@27..28 ")"
  Whitespace@28..44 "                "
  Comment@44..67 "# build-time expression"
```

### Field access

```pdx
add_resource = $choice.reward               # reference with a field
```

```text
Root@0..68
  Entry@0..29
    Key@0..12
      Scalar@0..12
        Word@0..12 "add_resource"
    Whitespace@12..13 " "
    Operator@13..14 "="
    Whitespace@14..15 " "
    Reference@15..29
      Dollar@15..16 "$"
      Name@16..22 "choice"
      Field@22..29
        Dot@22..23 "."
        Name@23..29 "reward"
  Whitespace@29..44 "               "
  Comment@44..68 "# reference with a field"
```

### Native colon

```pdx
save_event_target_as = event_target:probe   # native colon, must stay one scalar
```

```text
Root@0..80
  Entry@0..41
    Key@0..20
      Scalar@0..20
        Word@0..20 "save_event_target_as"
    Whitespace@20..21 " "
    Operator@21..22 "="
    Whitespace@22..23 " "
    Scalar@23..41
      Word@23..41 "event_target:probe"
  Whitespace@41..44 "   "
  Comment@44..80 "# native colon, must stay one scalar"
```

### Native parameter

```pdx
add_resource = { energy = $AMOUNT$ }        # native script parameter
```

```text
Root@0..69
  Entry@0..36
    Key@0..12
      Scalar@0..12
        Word@0..12 "add_resource"
    Whitespace@12..13 " "
    Operator@13..14 "="
    Whitespace@14..15 " "
    Block@15..36
      LBrace@15..16 "{"
      Whitespace@16..17 " "
      Entry@17..34
        Key@17..23
          Scalar@17..23
            Word@17..23 "energy"
        Whitespace@23..24 " "
        Operator@24..25 "="
        Whitespace@25..26 " "
        Scalar@26..34
          Word@26..34 "$AMOUNT$"
      Whitespace@34..35 " "
      RBrace@35..36 "}"
  Whitespace@36..44 "        "
  Comment@44..69 "# native script parameter"
```

### Native math

```pdx
value = @[ base_cost * 2 ]                  # native inline math
```

```text
Root@0..64
  Entry@0..26
    Key@0..5
      Scalar@0..5
        Word@0..5 "value"
    Whitespace@5..6 " "
    Operator@6..7 "="
    Whitespace@7..8 " "
    Scalar@8..26
      NativeMath@8..26 "@[ base_cost * 2 ]"
  Whitespace@26..44 "                  "
  Comment@44..64 "# native inline math"
```

### Missing value

```pdx
tech_probe = {
    cost =
    tier = 2
}
```

```text
Root@0..40
  Entry@0..40
    Key@0..10
      Scalar@0..10
        Word@0..10 "tech_probe"
    Whitespace@10..11 " "
    Operator@11..12 "="
    Whitespace@12..13 " "
    Block@13..40
      LBrace@13..14 "{"
      Whitespace@14..19 "\n    "
      Entry@19..25
        Key@19..23
          Scalar@19..23
            Word@19..23 "cost"
        Whitespace@23..24 " "
        Operator@24..25 "="
        MissingValue@25..25
      Whitespace@25..30 "\n    "
      Entry@30..38
        Key@30..34
          Scalar@30..34
            Word@30..34 "tier"
        Whitespace@34..35 " "
        Operator@35..36 "="
        Whitespace@36..37 " "
        Scalar@37..38
          Word@37..38 "2"
      Whitespace@38..39 "\n"
      RBrace@39..40 "}"
! missing-value@24..25
```

### Missing closing brace

```pdx
tech_a = {
    cost = 2000
tech_b = { tier = 1 }
```

```text
Root@0..48
  Entry@0..48
    Key@0..6
      Scalar@0..6
        Word@0..6 "tech_a"
    Whitespace@6..7 " "
    Operator@7..8 "="
    Whitespace@8..9 " "
    Block@9..48
      LBrace@9..10 "{"
      Whitespace@10..15 "\n    "
      Entry@15..26
        Key@15..19
          Scalar@15..19
            Word@15..19 "cost"
        Whitespace@19..20 " "
        Operator@20..21 "="
        Whitespace@21..22 " "
        Scalar@22..26
          Word@22..26 "2000"
      Whitespace@26..27 "\n"
      Entry@27..48
        Key@27..33
          Scalar@27..33
            Word@27..33 "tech_b"
        Whitespace@33..34 " "
        Operator@34..35 "="
        Whitespace@35..36 " "
        Block@36..48
          LBrace@36..37 "{"
          Whitespace@37..38 " "
          Entry@38..46
            Key@38..42
              Scalar@38..42
                Word@38..42 "tier"
            Whitespace@42..43 " "
            Operator@43..44 "="
            Whitespace@44..45 " "
            Scalar@45..46
              Word@45..46 "1"
          Whitespace@46..47 " "
          RBrace@47..48 "}"
      MissingRBrace@48..48
! unclosed-at-eof@0..6
```

### Stray closing brace

```pdx
tech_a = { cost = 2000 } }
tier = 2
```

```text
Root@0..35
  Entry@0..24
    Key@0..6
      Scalar@0..6
        Word@0..6 "tech_a"
    Whitespace@6..7 " "
    Operator@7..8 "="
    Whitespace@8..9 " "
    Block@9..24
      LBrace@9..10 "{"
      Whitespace@10..11 " "
      Entry@11..22
        Key@11..15
          Scalar@11..15
            Word@11..15 "cost"
        Whitespace@15..16 " "
        Operator@16..17 "="
        Whitespace@17..18 " "
        Scalar@18..22
          Word@18..22 "2000"
      Whitespace@22..23 " "
      RBrace@23..24 "}"
  Whitespace@24..25 " "
  Error@25..26
    RBrace@25..26 "}"
  Whitespace@26..27 "\n"
  Entry@27..35
    Key@27..31
      Scalar@27..31
        Word@27..31 "tier"
    Whitespace@31..32 " "
    Operator@32..33 "="
    Whitespace@33..34 " "
    Scalar@34..35
      Word@34..35 "2"
! stray-closing-brace@25..26
```
