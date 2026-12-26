use super::*;

#[test]
fn joint_workflow_fresh_environment() {
    run_joint_workflow(false);
}

#[test]
fn joint_workflow_upgraded_v14_environment() {
    run_joint_workflow(true);
}
