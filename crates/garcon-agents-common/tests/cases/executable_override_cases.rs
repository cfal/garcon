use garcon_agents_common::environment::executable_override::resolve_executable_override;

#[test]
fn resolves_executable_overrides() {
    for (command, platform, expected) in [
        ("pi", "linux", "pi"),
        ("pi", "linux", "pi"),
        ("bin/pi", "linux", "/bin/pi"),
        ("bin/pi", "win32", "\\bin\\pi"),
        ("bin/pi", "linux", "/bin/pi"),
        ("./bin/pi", "linux", "/bin/pi"),
        ("./bin/pi", "win32", "\\bin\\pi"),
        ("/usr/bin/pi", "linux", "/usr/bin/pi"),
        ("/usr/bin/pi", "win32", "/usr/bin/pi"),
        ("C:\\bin\\pi.exe", "win32", "C:\\bin\\pi.exe"),
        ("C:pi.exe", "win32", "C:\\pi.exe"),
        (
            "\\\\server\\share\\pi.exe",
            "win32",
            "\\\\server\\share\\pi.exe",
        ),
        ("..\\pi", "win32", "\\pi"),
        ("dir/", "linux", "/dir"),
        ("dir/pi/..", "linux", "/dir"),
        ("dir/pi/.", "linux", "/dir/pi"),
        ("", "linux", ""),
        ("", "win32", ""),
        ("dir/pi", "darwin", "/dir/pi"),
        ("a\\b", "linux", "a\\b"),
        ("a/b", "win32", "\\a\\b"),
        ("a\\b/", "win32", "\\a\\b"),
        ("/", "linux", "/"),
        (".", "linux", "."),
        ("..", "linux", ".."),
        ("dir/.hidden", "linux", "/dir/.hidden"),
        ("pi.exe", "win32", "pi.exe"),
        ("dir/pi ", "linux", "/dir/pi "),
        (" ", "linux", " "),
        ("~/bin/pi", "linux", "/~/bin/pi"),
        (
            "\u{65e5}\u{672c}/\u{8a9e}",
            "linux",
            "/\u{65e5}\u{672c}/\u{8a9e}",
        ),
        ("\\bin\\pi", "win32", "\\bin\\pi"),
        ("/bin/pi", "win32", "/bin/pi"),
        ("\u{212a}bin/pi", "linux", "/\u{212a}bin/pi"),
        ("bin/\u{a0}pi", "linux", "/bin/\u{a0}pi"),
        (
            "\u{65e5}\u{672c}/\u{8a9e} pi",
            "win32",
            "\\\u{65e5}\u{672c}\\\u{8a9e} pi",
        ),
        ("bin\\pi\u{301}", "win32", "\\bin\\pi\u{301}"),
        ("__proto__", "linux", "__proto__"),
        ("constructor", "__proto__", "constructor"),
        (".", "__proto__", "."),
        ("..", "constructor", ".."),
        ("pi.exe", "linux", "pi.exe"),
        ("dir//pi", "linux", "/dir/pi"),
        ("./", "linux", "/"),
        ("C:\\", "win32", "C:\\"),
        ("C:", "win32", "C:\\"),
        ("\\\\?\\C:\\bin\\pi.exe", "win32", "\\\\?\\C:\\bin\\pi.exe"),
        ("//server/share/pi", "win32", "//server/share/pi"),
        ("\\", "win32", "\\"),
    ] {
        assert_eq!(
            resolve_executable_override(command, Some(platform), "/"),
            expected,
            "{command:?} on {platform:?}"
        );
    }
}

#[test]
fn resolves_executable_override_on_the_host_platform() {
    let expected = if cfg!(windows) {
        "\\bin\\pi"
    } else {
        "/bin/pi"
    };
    assert_eq!(resolve_executable_override("bin/pi", None, "/"), expected);
}
