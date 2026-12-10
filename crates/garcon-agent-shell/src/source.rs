//! Parses shell submissions and builds the shell invocation.

use garcon_contract::chat_types::CommandOutputFormat;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::trim;

use crate::catalog::ShellFamily;

pub struct Submission<'a> {
    pub source: &'a str,
    pub format: CommandOutputFormat,
}

pub fn parse_submission(
    submission: &str,
    has_unpaired_surrogate: bool,
) -> Result<Submission<'_>, AgentIntegrationError> {
    let markdown = ["/markdown", "/md"].into_iter().find_map(|prefix| {
        let rest = submission.strip_prefix(prefix)?;
        if rest.is_empty() {
            Some(rest)
        } else if let Some(source) = rest.strip_prefix("\r\n") {
            Some(source)
        } else {
            rest.strip_prefix([' ', '\t', '\n'])
        }
    });
    let (source, format) = markdown.map_or((submission, CommandOutputFormat::Plain), |source| {
        (source, CommandOutputFormat::Markdown)
    });
    if trim(source).is_empty() || source.contains('\0') || has_unpaired_surrogate {
        return Err(AgentIntegrationError::new(
            AgentIntegrationErrorCode::INVALID_SETTINGS,
            "A non-empty, well-formed Unicode shell command without NUL bytes is required.",
            false,
            None,
        ));
    }
    Ok(Submission { source, format })
}

fn quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn command_footer(family: ShellFamily, result_path: &str) -> String {
    if family == ShellFamily::Fish {
        let quoted = result_path.replace('\\', "\\\\").replace('\'', "\\'");
        return format!(
            "set -l __garcon_status $status\nbuiltin pwd -P > '{quoted}'\nexit $__garcon_status"
        );
    }
    let quoted = quote_posix(result_path);
    format!("__garcon_status=$?\ncommand pwd -P > {quoted}\n(exit \"$__garcon_status\")")
}

pub fn shell_invocation(
    family: ShellFamily,
    source_path: &str,
    cwd: &str,
    result_path: &str,
) -> Vec<String> {
    let footer = command_footer(family, result_path);
    if family == ShellFamily::Fish {
        return vec![
            "-i".to_owned(),
            "-c".to_owned(),
            format!(
                "status job-control none; builtin cd $argv[2]; or exit $status; source $argv[1]\n{footer}"
            ),
            source_path.to_owned(),
            cwd.to_owned(),
        ];
    }
    let cd = if family == ShellFamily::Sh {
        "command cd"
    } else {
        "builtin cd"
    };
    // Bash interactive startup requires a terminal even with job control disabled.
    // `--norc` keeps a `bash -c` under SSH at shell level 1 from also sourcing
    // ~/.bashrc itself before the explicit source below.
    let (startup, mut flags) = if family == ShellFamily::Bash {
        (
            "shopt -s expand_aliases; if [ -f ~/.bashrc ]; then . ~/.bashrc; fi; ",
            vec!["--norc".to_owned(), "-c".to_owned()],
        )
    } else {
        ("", vec!["-i".to_owned(), "-c".to_owned()])
    };
    // Dash otherwise returns to interactive stdin after a sourced syntax error.
    let noninteractive = if family == ShellFamily::Sh {
        "(set +i) 2>/dev/null && set +i; "
    } else {
        ""
    };
    let cwd = quote_posix(cwd);
    let source = quote_posix(source_path);
    flags.push(format!(
        "{startup}{noninteractive}set +m; {cd} -P -- {cwd} || exit $?; . {source}\n{footer}"
    ));
    flags
}
