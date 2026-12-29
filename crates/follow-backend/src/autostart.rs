//! The Windows login task's XML and command lines, apart from the calls that
//! use them so they're tested on every system.
#![cfg_attr(not(windows), allow(dead_code))]

pub(crate) fn daemon_arguments(args: &[String]) -> String {
    let mut arguments = "daemon".to_string();
    for a in args {
        arguments.push(' ');
        push_windows_quoted(&mut arguments, a);
    }
    arguments
}

/// So `CommandLineToArgvW` reads it back unchanged (`daemon_arguments_read_back_as_given`).
fn push_windows_quoted(line: &mut String, arg: &str) {
    line.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                line.extend(std::iter::repeat_n('\\', 2 * backslashes + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.extend(std::iter::repeat_n('\\', backslashes));
                line.push(c);
                backslashes = 0;
            }
        }
    }
    line.extend(std::iter::repeat_n('\\', 2 * backslashes));
    line.push('"');
}

pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A task that starts `<exe> <arguments>` when `user` logs in. Not `/SC
/// ONLOGON`: that form starts at any user's login, which needs administrator
/// rights, and its defaults stop the task after 3 days and don't start it on
/// battery.
pub(crate) fn logon_task_xml(user: &str, exe: &str, arguments: &str) -> String {
    let user = xml_escape(user);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts follow-me when you log in.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>
"#,
        xml_escape(exe),
        xml_escape(arguments),
    )
}

/// UTF-16 with a byte order mark, which schtasks reads reliably; UTF-8
/// depends on the code page.
pub(crate) fn utf16_file(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

/// For `ShellExecuteExW`, which takes the arguments as one string.
pub(crate) fn command_line(args: &[&str]) -> String {
    let mut line = String::new();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        if a.is_empty() || a.contains([' ', '\t', '\n', '"']) {
            push_windows_quoted(&mut line, a);
        } else {
            line.push_str(a);
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escapes_what_would_break_it() {
        assert_eq!(
            xml_escape(r#"a&b<c>d"e"#),
            "a&amp;b&lt;c&gt;d&quot;e",
            "& first, or the others' escapes would be escaped again"
        );
    }

    fn element<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        xml.split(open.as_str())
            .skip(1)
            .map(|rest| rest.split(close.as_str()).next().unwrap())
            .collect()
    }

    #[test]
    fn the_task_is_this_users_and_runs_on_battery_for_ever() {
        let xml = logon_task_xml(
            r"DOM&AIN\me",
            r"C:\Program Files\follow-me <x>\follow-me.exe",
            &daemon_arguments(&["--preset".into(), "a & b".into()]),
        );
        assert_eq!(
            element(&xml, "UserId"),
            [r"DOM&amp;AIN\me", r"DOM&amp;AIN\me"],
            "the trigger's and the principal's"
        );
        assert_eq!(
            element(&xml, "Command"),
            [r"C:\Program Files\follow-me &lt;x&gt;\follow-me.exe"]
        );
        assert_eq!(
            element(&xml, "Arguments"),
            ["daemon &quot;--preset&quot; &quot;a &amp; b&quot;"]
        );
        assert_eq!(element(&xml, "ExecutionTimeLimit"), ["PT0S"]);
        assert_eq!(element(&xml, "DisallowStartIfOnBatteries"), ["false"]);
        assert_eq!(element(&xml, "StopIfGoingOnBatteries"), ["false"]);
        assert_eq!(element(&xml, "LogonType"), ["InteractiveToken"]);
        assert_eq!(element(&xml, "RunLevel"), ["LeastPrivilege"]);
    }

    #[test]
    fn the_task_file_is_utf16_with_a_byte_order_mark() {
        let bytes = utf16_file("<é");
        assert_eq!(bytes, [0xFF, 0xFE, b'<', 0, 0xE9, 0]);
        assert!(
            logon_task_xml("u", "e", "a").starts_with(r#"<?xml version="1.0" encoding="UTF-16"?>"#)
        );
    }

    #[test]
    fn daemon_arguments_are_each_quoted() {
        assert_eq!(daemon_arguments(&[]), "daemon");
        assert_eq!(
            daemon_arguments(&["--preset".into(), "my game".into()]),
            r#"daemon "--preset" "my game""#
        );
    }

    #[test]
    fn the_elevated_command_line_quotes_only_what_needs_it() {
        let path = r"C:\Users\Jo Bloggs\AppData\Local\Temp\follow-me-task-1.xml";
        assert_eq!(
            command_line(&["/Create", "/F", "/TN", "follow-me", "/XML", path]),
            format!(r#"/Create /F /TN follow-me /XML "{path}""#)
        );
        assert_eq!(command_line(&[r#"say "hi""#]), r#""say \"hi\"""#);
        assert_eq!(command_line(&[]), "");
        assert_eq!(
            command_line(&[r"C:\a b\", "", r"C:\x\y", r#"a\"b"#]),
            r#""C:\a b\\" "" C:\x\y "a\\\"b""#
        );
        for awkward in awkward() {
            assert_eq!(windows_args(&command_line(&[awkward])), [awkward]);
        }
        let all: Vec<&str> = awkward().to_vec();
        assert_eq!(windows_args(&command_line(&all)), all);
    }

    fn awkward() -> [&'static str; 11] {
        [
            "my game",
            r#"say "hi""#,
            r"C:\dir with space\",
            r"C:\dir\",
            r#"a\"b"#,
            r#"a\\"b c"#,
            r"\\server\share",
            "100% $HOME",
            "",
            "\"",
            r"\",
        ]
    }

    /// How `CommandLineToArgvW` splits a command line, past the program name.
    fn windows_args(line: &str) -> Vec<String> {
        let mut args = Vec::new();
        let mut chars = line.chars().peekable();
        loop {
            while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
            if chars.peek().is_none() {
                return args;
            }
            let (mut arg, mut quoted) = (String::new(), false);
            while let Some(&c) = chars.peek() {
                if !quoted && (c == ' ' || c == '\t') {
                    break;
                }
                chars.next();
                match c {
                    '\\' => {
                        let mut n = 1;
                        while chars.next_if_eq(&'\\').is_some() {
                            n += 1;
                        }
                        if chars.peek() == Some(&'"') {
                            arg.extend(std::iter::repeat_n('\\', n / 2));
                            if n % 2 == 1 {
                                chars.next();
                                arg.push('"');
                            }
                        } else {
                            arg.extend(std::iter::repeat_n('\\', n));
                        }
                    }
                    '"' if quoted && chars.peek() == Some(&'"') => {
                        chars.next();
                        arg.push('"');
                    }
                    '"' => quoted = !quoted,
                    c => arg.push(c),
                }
            }
            args.push(arg);
        }
    }

    #[test]
    fn daemon_arguments_read_back_as_given() {
        let args: Vec<String> = awkward().iter().map(|a| a.to_string()).collect();
        let line = daemon_arguments(&args);
        let mut want = vec!["daemon".to_string()];
        want.extend(args);
        assert_eq!(windows_args(&line), want, "{line}");
        assert_eq!(
            daemon_arguments(&[r"C:\dir\".into(), r#"say "hi""#.into()]),
            r#"daemon "C:\dir\\" "say \"hi\"""#
        );
    }
}
