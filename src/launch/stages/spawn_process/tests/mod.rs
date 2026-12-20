use super::*;

#[test]
fn spawn_record_carries_the_stand_in_flag() {
    let mut ctx = PipelineContext::new(480);
    assert!(!spawn_record(&ctx, 7).stand_in);
    ctx.stand_in = true;
    let rec = spawn_record(&ctx, 7);
    assert!(rec.stand_in);
    assert_eq!((rec.app_id, rec.pid), (480, 7));
}
