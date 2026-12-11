use garcon_agents_common::environment::executable_override::resolve_executable_override;

#[test]
fn resolves_executable_overrides() {
    for (command, platform, expected) in [
        ("pi", Some("linux"), "pi"),
        ("pi", None, "pi"),
        ("bin/pi", Some("linux"), "/bin/pi"),
        ("bin/pi", Some("win32"), "\\bin\\pi"),
        ("bin/pi", None, "/bin/pi"),
        ("./bin/pi", Some("linux"), "/bin/pi"),
        ("./bin/pi", Some("win32"), "\\bin\\pi"),
        ("/usr/bin/pi", Some("linux"), "/usr/bin/pi"),
        ("/usr/bin/pi", Some("win32"), "/usr/bin/pi"),
        ("C:\\bin\\pi.exe", Some("win32"), "C:\\bin\\pi.exe"),
        ("C:pi.exe", Some("win32"), "C:\\pi.exe"),
        (
            "\\\\server\\share\\pi.exe",
            Some("win32"),
            "\\\\server\\share\\pi.exe",
        ),
        ("..\\pi", Some("win32"), "\\pi"),
        ("dir/", Some("linux"), "/dir"),
        ("dir/pi/..", Some("linux"), "/dir"),
        ("dir/pi/.", Some("linux"), "/dir/pi"),
        ("", Some("linux"), ""),
        ("", Some("win32"), ""),
        ("dir/pi", Some("darwin"), "/dir/pi"),
        ("a\\b", Some("linux"), "a\\b"),
        ("a/b", Some("win32"), "\\a\\b"),
        ("a\\b/", Some("win32"), "\\a\\b"),
        ("/", Some("linux"), "/"),
        (".", Some("linux"), "."),
        ("..", Some("linux"), ".."),
        ("dir/.hidden", Some("linux"), "/dir/.hidden"),
        ("pi.exe", Some("win32"), "pi.exe"),
        ("dir/pi ", Some("linux"), "/dir/pi "),
        (" ", Some("linux"), " "),
        ("~/bin/pi", Some("linux"), "/~/bin/pi"),
        (
            "\u{65e5}\u{672c}/\u{8a9e}",
            Some("linux"),
            "/\u{65e5}\u{672c}/\u{8a9e}",
        ),
        ("\\bin\\pi", Some("win32"), "\\bin\\pi"),
        ("/bin/pi", Some("win32"), "/bin/pi"),
        ("\u{212a}bin/pi", Some("linux"), "/\u{212a}bin/pi"),
        ("bin/\u{a0}pi", Some("linux"), "/bin/\u{a0}pi"),
        (
            "\u{65e5}\u{672c}/\u{8a9e} pi",
            Some("win32"),
            "\\\u{65e5}\u{672c}\\\u{8a9e} pi",
        ),
        ("bin\\pi\u{301}", Some("win32"), "\\bin\\pi\u{301}"),
        ("__proto__", Some("linux"), "__proto__"),
        ("constructor", Some("__proto__"), "constructor"),
        (".", Some("__proto__"), "."),
        ("..", Some("constructor"), ".."),
        ("pi.exe", Some("linux"), "pi.exe"),
        ("dir//pi", Some("linux"), "/dir/pi"),
        ("./", Some("linux"), "/"),
        ("C:\\", Some("win32"), "C:\\"),
        ("C:", Some("win32"), "C:\\"),
        (
            "\\\\?\\C:\\bin\\pi.exe",
            Some("win32"),
            "\\\\?\\C:\\bin\\pi.exe",
        ),
        ("//server/share/pi", Some("win32"), "//server/share/pi"),
        ("\\", Some("win32"), "\\"),
    ] {
        assert_eq!(
            resolve_executable_override(command, Some(platform.unwrap_or("linux")), "/"),
            expected,
            "{command:?} on {platform:?}"
        );
    }
}
