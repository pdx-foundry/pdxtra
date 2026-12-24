mod lex;
mod parser;
mod syntax;

#[cfg(test)]
mod tests;

use parser::parse_syntax;
use rowan::{NodeOrToken, WalkEvent};
use std::fmt::Write;
use std::{env, fs, io, path::PathBuf};
use syntax::{Mode, Parse};

const EXAMPLES: &[(&str, &str)] = &[
    (
        "Registry marker",
        "tech_x: technology = { cost = 2000 }        # registry marker",
    ),
    (
        "Scope cast",
        "from as country = { is_nomadic = no }       # scope cast",
    ),
    (
        "Constructed key",
        "!{$ID}_!{$level}: technology = { }          # interpolation in a key",
    ),
    (
        "Product",
        "cost = ($base_cost * $level)                # build-time expression",
    ),
    (
        "Field access",
        "add_resource = $choice.reward               # reference with a field",
    ),
    (
        "Native colon",
        "save_event_target_as = event_target:probe   # native colon, must stay one scalar",
    ),
    (
        "Native parameter",
        "add_resource = { energy = $AMOUNT$ }        # native script parameter",
    ),
    (
        "Native math",
        "value = @[ base_cost * 2 ]                  # native inline math",
    ),
    (
        "Missing value",
        "tech_probe = {\n    cost =\n    tier = 2\n}",
    ),
    (
        "Missing closing brace",
        "tech_a = {\n    cost = 2000\ntech_b = { tier = 1 }",
    ),
    (
        "Stray closing brace",
        "tech_a = { cost = 2000 } }\ntier = 2",
    ),
];

fn dump(parse: &Parse, output: &mut String) {
    let mut depth = 0;
    for event in parse.syntax().preorder_with_tokens() {
        match event {
            WalkEvent::Enter(element) => {
                write!(
                    output,
                    "{:width$}{:?}@{:?}",
                    "",
                    element.kind(),
                    element.text_range(),
                    width = depth * 2
                )
                .unwrap();
                if let NodeOrToken::Token(token) = element {
                    write!(output, " {:?}", token.text()).unwrap();
                }
                output.push('\n');
                depth += 1;
            }
            WalkEvent::Leave(_) => depth -= 1,
        }
    }

    for diagnostic in &parse.diagnostics {
        writeln!(output, "! {}@{:?}", diagnostic.code, diagnostic.range).unwrap();
    }
}

fn examples() -> String {
    let mut output = String::new();
    for (heading, source) in EXAMPLES {
        writeln!(output, "### {heading}\n\n```pdx\n{source}\n```\n\n```text").unwrap();
        let parse = parse_syntax(source, Mode::Augmented);
        assert_eq!(parse.syntax().text().to_string(), *source);
        dump(&parse, &mut output);
        output.push_str("```\n\n");
    }
    output
}

fn main() -> io::Result<()> {
    let files = env::args_os().skip(1).map(PathBuf::from);
    if files.len() == 0 {
        println!("{}", examples().trim_end());
        return Ok(());
    }

    for path in files {
        let source = fs::read_to_string(&path)?;
        let parse = parse_syntax(&source, Mode::Plain);
        if parse.syntax().text().to_string().as_bytes() != source.as_bytes() {
            return Err(io::Error::other(format!("{} differs", path.display())));
        }
        println!("{}  {} bytes identical", path.display(), source.len());
    }
    Ok(())
}
