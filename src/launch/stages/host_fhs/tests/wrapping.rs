use super::super::*;
use std::path::PathBuf;

#[test]
fn wrapper_becomes_the_program() {
    let mut spec = CommandSpec {
        program: PathBuf::from("/rt/_v2-entry-point"),
        args: vec![
            "--verb=waitforexitandrun".into(),
            "--".into(),
            "proton".into(),
        ],
        cwd: Some(PathBuf::from("/game")),
        env: HashMap::from([("A".to_string(), "1".to_string())]),
    };
    wrap(&mut spec, Path::new("/run/current-system/sw/bin/steam-run"));
    assert_eq!(
        spec.program,
        PathBuf::from("/run/current-system/sw/bin/steam-run")
    );
    assert_eq!(
        spec.args,
        vec![
            "/rt/_v2-entry-point",
            "--verb=waitforexitandrun",
            "--",
            "proton"
        ]
    );
    // Cwd and env stay put.
    assert_eq!(spec.cwd, Some(PathBuf::from("/game")));
    assert_eq!(spec.env.get("A").map(String::as_str), Some("1"));
}

#[tokio::test]
async fn umu_launches_are_left_alone() {
    let mut ctx = PipelineContext::new(70);
    ctx.use_umu = true;
    ctx.command_spec = Some(CommandSpec {
        program: PathBuf::from("/nix/store/x-umu/bin/umu-run"),
        ..Default::default()
    });
    HostFhsStage.execute(&mut ctx).await.unwrap();
    assert_eq!(
        ctx.command_spec.unwrap().program,
        PathBuf::from("/nix/store/x-umu/bin/umu-run")
    );
}
