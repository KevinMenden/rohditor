//! The custom **Agent**'s command as the text the user types in the settings, and back.

use std::collections::BTreeMap;

use rohditor_engine::settings::CustomAgentCommand;

/// What the fields of the custom agent hold.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct CommandText {
    pub program: String,
    /// Separated by spaces; see [`split_arguments`] for the quoting.
    pub arguments: String,
    /// One `NAME=value` per line.
    pub environment: String,
}

impl CommandText {
    pub fn new(command: &CustomAgentCommand) -> Self {
        let arguments: Vec<_> = command.args.iter().map(|arg| quoted(arg)).collect();
        let environment: Vec<_> = command
            .env
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        Self {
            program: command.program.clone(),
            arguments: arguments.join(" "),
            environment: environment.join("\n"),
        }
    }

    /// The command the texts describe; none without a program. The error is for the user.
    pub fn parse(&self) -> Result<Option<CustomAgentCommand>, String> {
        let program = self.program.trim();
        if program.is_empty() {
            return Ok(None);
        }
        Ok(Some(CustomAgentCommand {
            program: program.to_owned(),
            args: split_arguments(&self.arguments)?,
            env: parse_environment(&self.environment)?,
        }))
    }
}

/// Split at whitespace outside double quotes. Inside them, `""` is a quote itself. A backslash
/// has no special meaning, so Windows paths can be typed as they are.
fn split_arguments(text: &str) -> Result<Vec<String>, String> {
    let mut arguments = Vec::new();
    let mut current: Option<String> = None;
    let mut in_quotes = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' if in_quotes && characters.peek() == Some(&'"') => {
                characters.next();
                current.get_or_insert_default().push('"');
            }
            '"' => {
                in_quotes = !in_quotes;
                // Also for `""`, an empty argument.
                current.get_or_insert_default();
            }
            _ if character.is_whitespace() && !in_quotes => arguments.extend(current.take()),
            _ => current.get_or_insert_default().push(character),
        }
    }
    if in_quotes {
        return Err("The arguments have an opening quote without a closing one.".to_owned());
    }
    arguments.extend(current);
    Ok(arguments)
}

/// The text [`split_arguments`] reads as the one argument `argument`.
fn quoted(argument: &str) -> String {
    let plain = !argument.is_empty()
        && !argument.contains(|character: char| character == '"' || character.is_whitespace());
    if plain {
        argument.to_owned()
    } else {
        format!("\"{}\"", argument.replace('"', "\"\""))
    }
}

/// One `NAME=value` per line, without the blank lines. An error names the line but does not
/// repeat it, as it may hold a secret.
fn parse_environment(text: &str) -> Result<BTreeMap<String, String>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            line.split_once('=')
                .map(|(name, value)| (name.trim().to_owned(), value.to_owned()))
                .filter(|(name, _)| !name.is_empty())
                .ok_or_else(|| format!("Line {} of the environment is not NAME=value.", index + 1))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(program: &str, arguments: &str, environment: &str) -> CommandText {
        CommandText {
            program: program.into(),
            arguments: arguments.into(),
            environment: environment.into(),
        }
    }

    #[test]
    fn a_command_needs_a_program() {
        assert_eq!(text("  ", "--acp", "bad line").parse(), Ok(None));
        let command = text(" my-agent ", "", "")
            .parse()
            .expect("valid")
            .expect("has a program");
        assert_eq!(command.program, "my-agent");
        assert!(command.args.is_empty() && command.env.is_empty());
    }

    #[test]
    fn arguments_split_at_spaces_outside_quotes() {
        let split = |text| split_arguments(text).expect("valid");
        assert_eq!(split("  --acp   -v "), ["--acp", "-v"]);
        assert_eq!(
            split(r#""C:\My Agents\" --dir="a b" """#),
            [r"C:\My Agents\", "--dir=a b", ""]
        );
        assert_eq!(split(r#""say ""hi""""#), [r#"say "hi""#]);
        assert!(split_arguments("--dir \"a b").is_err());
    }

    #[test]
    fn environment_has_one_variable_per_line() {
        let env = parse_environment("A=1\n\n  B = x=y\nEMPTY=\n").expect("valid");
        let expected = [("A", "1"), ("B", " x=y"), ("EMPTY", "")];
        assert_eq!(
            env,
            expected.map(|(k, v)| (k.to_owned(), v.to_owned())).into()
        );
        for bad in ["A=1\nsecret", "A=1\n=secret"] {
            let error = parse_environment(bad).expect_err("not NAME=value");
            assert_eq!(error, "Line 2 of the environment is not NAME=value.");
        }
    }

    #[test]
    fn a_saved_command_fills_the_fields_and_parses_back() {
        let command = CustomAgentCommand {
            program: "/opt/my agent/run".into(),
            args: ["--acp", "", "a b", r#"{"k": 1}"#, "\"", r"C:\x y\"]
                .map(str::to_owned)
                .into(),
            env: [("A", "1"), ("B", "x = y")]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
        };
        assert_eq!(CommandText::new(&command).parse(), Ok(Some(command)));
    }
}
