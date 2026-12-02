use super::*;
use std::process::Command;

fn junction(link: &Path, target: &Path) {
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_TARGET -ErrorAction Stop | Out-Null"])
        .env("TEST_LINK", link)
        .env("TEST_TARGET", target)
        .output()
        .expect("PowerShell creates the test junction");
    assert!(
        output.status.success(),
        "junction setup failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn returns_ordinary_drive_paths_for_existing_and_missing_targets() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("Project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("present.txt"), "test").unwrap();
    let canonical = std::fs::canonicalize(&project).unwrap();
    let ordinary = canonical
        .to_str()
        .unwrap()
        .strip_prefix(r"\\?\")
        .expect("native canonical drive path");
    for relative in ["present.txt", r"future\nested\file.txt"] {
        let result = resolve_real_within_base(project.to_str().unwrap(), relative)
            .await
            .unwrap();
        assert_eq!(Path::new(&result), Path::new(ordinary).join(relative));
        assert!(!result.starts_with(r"\\?\"));
    }
}

#[tokio::test]
async fn rejects_a_sibling_with_the_project_name_as_a_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let sibling = temp.path().join("project-other");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    for outside in [&sibling, &sibling.join("future.txt")] {
        let result =
            resolve_real_within_base(project.to_str().unwrap(), outside.to_str().unwrap()).await;
        assert!(
            matches!(result, Err(ProjectPathError::Boundary(_))),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn checks_the_junction_target_even_when_the_requested_leaf_does_not_exist() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let inside = project.join("actual directory");
    let outside = temp.path().join("project-other");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::create_dir(&outside).unwrap();
    junction(&project.join("inside"), &inside);
    junction(&project.join("outside"), &outside);
    let root = project.to_str().unwrap();
    for (alias, target) in [
        ("inside", "actual directory"),
        (r"inside\new\file", r"actual directory\new\file"),
    ] {
        assert_eq!(
            resolve_real_within_base(root, alias).await.unwrap(),
            resolve_real_within_base(root, target).await.unwrap()
        );
    }
    for target in ["outside", r"outside\new\file"] {
        let result = resolve_real_within_base(root, target).await;
        assert!(
            matches!(result, Err(ProjectPathError::Boundary(_))),
            "{result:?}"
        );
    }
}
