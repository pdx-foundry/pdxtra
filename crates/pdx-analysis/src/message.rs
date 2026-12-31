use crate::{Argument, Code, Diagnostic};

/// Shared wording for command-line and editor diagnostics.
pub fn message(d: &Diagnostic) -> String {
    use Code::*;
    let (arguments, source) = match d.arguments.as_slice() {
        [args @ .., Argument::Library(name)] => (args, format!(" from {name}")),
        args => (args, String::new()),
    };
    let cast = if matches!(arguments.last(), Some(Argument::ScopeCast(_))) {
        " from a scope cast"
    } else {
        ""
    };
    match d.code {
        InvalidSuppression => match arguments {
            [Argument::Id(code)] if Code::from_name(code).is_some() => {
                format!("Cannot suppress '{code}'.")
            }
            [Argument::Id(code)] => format!("Unknown diagnostic code '{code}'."),
            _ => "Specify one diagnostic code after pdx-ignore-next-line. Use -- before a reason."
                .into(),
        },
        UnusedSuppression => {
            let [Argument::Id(code)] = arguments else {
                unreachable!()
            };
            format!("No suppressible '{code}' diagnostic starts on the next line.")
        }
        DuplicateLocalizationKey => {
            "Another field generates this localization key. Choose a different key.".into()
        }
        LocalizationConflict => {
            "Different translations for the same key, language and layer.".into()
        }
        IncompleteLocalization => "The library translation is incomplete.".into(),
        LocalizationMissingBom => "Add a UTF-8 byte-order mark at the start of the file.".into(),
        LocalizationLanguageMismatch => {
            "Move this section to a file with its language marker in the filename.".into()
        }
        LocalizationBeforeHeader => "Add a language header before this entry.".into(),
        LocalizationMalformedEntry => {
            "Expected a key, colon, optional decimal version and quoted text.".into()
        }
        LocalizationMultipleLanguages => "Use a separate file for each language.".into(),

        UnsupportedBuildForm => {
            let [Argument::ActualKind(form)] = arguments else {
                unreachable!()
            };
            format!("{form} is not supported yet.")
        }
        MissingRegistryMarker => {
            "Add a registry marker after the name, for example ': technology'.".into()
        }
        MissingTexture | MissingFile | CircularSprite | ConflictingSprite | ConflictingAsset => {
            let chain = arguments
                .iter()
                .filter_map(|arg| match arg {
                    Argument::Id(id) => Some(id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            match d.code {
                MissingTexture => format!("Missing texture{source}: {chain}."),
                MissingFile => format!("Missing file{source}: {chain}."),
                ConflictingAsset => {
                    format!("Asset validity depends on load order. Failing path{source}: {chain}.")
                }
                CircularSprite => format!("Circular sprite inheritance{source}: {chain}."),
                _ => {
                    format!("Sprite validity depends on load order. Failing path{source}: {chain}.")
                }
            }
        }
        FlagKindMismatch => {
            let [Argument::Id(name), Argument::ExpectedKind(used), kinds @ ..] = arguments else {
                unreachable!()
            };
            let declared = kinds
                .iter()
                .filter_map(|arg| match arg {
                    Argument::ActualKind(kind) => Some(kind.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("Flag '{name}' is used as {used}{source} but declared as {declared}.")
        }
        UnknownReference => {
            let mut message = match arguments {
                [Argument::Id(id), Argument::ExpectedKind(kind), ..] => {
                    format!("Unknown {kind} '{id}'{source}.")
                }
                _ => "Unknown definition reference.".into(),
            };
            if let [Argument::Id(_), Argument::ExpectedKind(_), rest @ ..] = arguments {
                for link in rest {
                    if let Argument::Id(id) = link {
                        message.push_str(&format!(" Referenced by '{id}'."));
                    }
                }
            }
            if let Some(Argument::SuggestedId(near)) = arguments.last() {
                message.push_str(&format!(" Did you mean '{near}'?"));
            }
            message
        }
        UnknownKind => match d.arguments.first() {
            Some(Argument::SuggestedKind(kind)) => {
                format!("Unknown registry kind. Did you mean '{kind}'?")
            }
            _ => "Unknown registry kind.".into(),
        },
        MissingField => match d.arguments.first() {
            Some(Argument::FieldName(name)) => format!(
                "Missing field '{name}'. Choose a value allowed by the rules for this block."
            ),
            _ => "Missing field.".into(),
        },
        DuplicateField => "Field specified more than once.".into(),
        ForbiddenField => "This field is not allowed here.".into(),
        UndeclaredParameter
        | UnusedParameter
        | UnsafeOptionalParameter
        | ConflictingParameterDefault
        | HiddenParameterDefault => {
            let [Argument::Id(name)] = arguments else {
                unreachable!()
            };
            match d.code {
                UndeclaredParameter => format!("Declare parameter '{name}' in the signature."),
                UnusedParameter => format!("The body does not use parameter '{name}'."),
                UnsafeOptionalParameter => {
                    format!("Guard this use of optional parameter '{name}' or supply a default.")
                }
                ConflictingParameterDefault => {
                    format!("The default for '{name}' differs from the signature.")
                }
                _ => format!("This presence test can hide the default for '{name}'."),
            }
        }
        ParameterConflict => match &d.arguments[..] {
            [
                Argument::Id(name),
                Argument::ExpectedKind(expected),
                Argument::ActualKind(found),
            ] => format!(
                "Script parameter '{name}' requires {expected} here and {found} at another use."
            ),
            _ => "Incompatible types for a script parameter.".into(),
        },
        ConflictingInlineScript => match arguments {
            [Argument::Id(path)] => format!(
                "Dependencies supply different bodies for inline script '{path}'. Skipped expansion."
            ),
            _ => "Conflicting inline scripts. Skipped expansion.".into(),
        },
        ConflictingSignatures => {
            let [Argument::Id(id)] = arguments else {
                unreachable!()
            };
            format!(
                "Conflicting signatures for '{id}'{source}. Only shared requirements were checked."
            )
        }
        MissingArgument | UnknownArgument | DuplicateArgument | InvalidArgument => {
            let [Argument::Id(id), Argument::FieldName(name), details @ ..] = arguments else {
                return "Invalid script call.".into();
            };
            match (d.code, details) {
                (MissingArgument, _) => format!("Missing argument '{name}' for {id}{source}."),
                (DuplicateArgument, _) => {
                    format!("Argument '{name}' occurs more than once in {id}{source}.")
                }
                (UnknownArgument, [Argument::SuggestedId(near)]) => {
                    format!("Unknown argument '{name}' for {id}{source}. Did you mean '{near}'?")
                }
                (UnknownArgument, _) => format!("Unknown argument '{name}' for {id}{source}."),
                (_, [Argument::ExpectedKind(ty), ..]) => {
                    format!("Argument '{name}' for {id}{source} requires {ty}.")
                }
                _ => format!("Invalid argument '{name}' for {id}{source}."),
            }
        }
        AmbiguousEventName => match arguments {
            [Argument::Id(name)] => format!("Event name '{name}' is ambiguous. Use a unique name."),
            _ => unreachable!(),
        },
        InvalidOperator => "Expected '='.".into(),
        InvalidRegistryMarker | InvalidValue => {
            let forms = d
                .arguments
                .iter()
                .filter_map(|arg| match arg {
                    Argument::ExpectedForm(form) => Some(form.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            format!("Expected {}.", forms.join(" or "))
        }
        InvalidScopeCast => match arguments {
            [Argument::ExpectedForm(form)] => format!("A scope cast requires {form}."),
            _ => "A scope cast requires a scope expression and a block.".into(),
        },
        RedundantScopeCast => match arguments {
            [Argument::ScopeType(name)] => {
                format!("This expression already resolves to {name}. Remove the scope cast.")
            }
            _ => "This scope cast has no effect.".into(),
        },
        EventScopeMismatch => match arguments {
            [
                Argument::Id(id),
                Argument::FieldName(slot),
                Argument::ExpectedForm(expected),
                Argument::ScopeType(found) | Argument::ScopeCast(found),
            ] => format!("Event '{id}' requires {expected} for {slot}, found {found}{cast}."),
            _ => "The supplied scope differs from the event declaration.".into(),
        },
        InvalidEventTarget => match arguments {
            [Argument::ExpectedForm(form)] => {
                format!("Expected {form} in the event target declaration.")
            }
            _ => "Invalid event target declaration.".into(),
        },
        DuplicateEventTarget => "This event target already has a declaration.".into(),
        EventTargetScopeMismatch => match arguments {
            [
                Argument::Id(name),
                Argument::ExpectedForm(expected),
                Argument::ScopeType(found) | Argument::ScopeCast(found),
            ] => format!("Event target '{name}' requires {expected}, found {found}{cast}."),
            _ => "The saved scope differs from the declared event target type.".into(),
        },
        EventTargetOverwrite => match arguments {
            [
                Argument::Id(name),
                Argument::ExpectedForm(previous),
                Argument::ScopeType(found) | Argument::ScopeCast(found),
            ] => format!(
                "Saving {found}{cast} as '{name}' can replace an incompatible {previous} target{source}."
            ),
            _ => "This save can replace an incompatible event target.".into(),
        },
        ScopeMismatch => match arguments {
            [
                Argument::FieldName(name),
                Argument::ScopeSlot(slot),
                Argument::ExpectedForm(expected),
                Argument::ScopeType(found) | Argument::ScopeCast(found),
            ] => format!("{name}{source} requires {expected} in {slot}, found {found}{cast}."),
            [
                Argument::Id(id),
                Argument::ExpectedKind(expected),
                Argument::ActualKind(found),
            ] => format!("Mismatched event kind for {id}. Expected {expected}, found {found}."),
            [
                Argument::FieldName(name),
                Argument::ExpectedForm(expected),
                slots @ ..,
                Argument::ScopeType(found) | Argument::ScopeCast(found),
            ] => {
                let mut message = format!(
                    "Mismatched scope for {name}. Expected {expected}, found {found}{cast}."
                );
                for pair in slots.as_chunks::<2>().0 {
                    if let [Argument::ScopeSlot(slot), Argument::ScopeType(ty)] = pair {
                        message.push_str(&format!(" This event declares {slot} as {ty}."));
                    }
                }
                message
            }
            _ => "Mismatched scope.".into(),
        },
        UnknownField => match arguments {
            [Argument::FieldName(name)] => format!(
                "Unknown field '{name}'. Check the spelling and the fields allowed in this block."
            ),
            _ => "Unknown field.".into(),
        },
        MissingModule => match arguments {
            [Argument::Id(path)] => format!("Cannot read module file '{path}'."),
            _ => "Missing module file.".into(),
        },
        DuplicateModule => "This module was already declared.".into(),
        CircularModule => "A module cannot declare itself or an ancestor.".into(),
        OutputConflict => format!(
            "The file generated from '{}' conflicts with the project file '{}'.",
            d.location.path.display(),
            d.related[0].path.display()
        ),
        ConflictingOutputName => "Another module already uses this output name.".into(),
        DuplicateOutputName => "This file already sets 'output_name'.".into(),
        NestedOutputName => "Set 'output_name' directly in the entry or a top-level module.".into(),
        InvalidOutputName => "Use a file name that is valid on Windows and macOS.".into(),
        OutsideBuild => "This file is outside the build. Declare it with 'module = name'.".into(),
        MissingEntry => format!("Expected entry file '{}'.", d.location.path.display()),
        MissingName => "Expected a name.".into(),
        MissingClosingBrace => "Expected a closing brace.".into(),
        MissingValue => "Expected a value.".into(),
        UnexpectedToken => "Unexpected token.".into(),
        UnterminatedString => "Expected a closing quote.".into(),
        InvalidToken => "Invalid token.".into(),
        Syntax => "Invalid syntax.".into(),
        NestingLimit => "Nesting limit exceeded.".into(),
        StrayClosingBrace => "Closing brace has no matching opening brace.".into(),
        UnclosedAtEof => "Block is still open at the end of the file.".into(),
        OperatorLessEntry => "Expected an operator after the name.".into(),
    }
}
