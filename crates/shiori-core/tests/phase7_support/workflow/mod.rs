use super::*;

mod setup;
mod state;
mod step1;
mod step2_confirm_merge;
mod step2_exports;
mod step2_model_transfer;
mod step3_failover_tenant;
mod step3_model_switch;
mod step3_restart_reconnect;
mod step3_restore;

pub(crate) use setup::joint_setup;
pub(crate) use state::*;

pub(crate) fn run_joint_workflow(upgraded: bool) {
    let mut st = joint_setup(upgraded);
    step1::step1(&mut st);
    step2_confirm_merge::step2_confirm_merge(&mut st);
    step2_model_transfer::step2_model_transfer(&mut st);
    step2_exports::step2_exports(&mut st);
    step3_model_switch::step3_model_switch(&mut st);
    step3_restart_reconnect::step3_restart_reconnect(&mut st);
    step3_restore::step3_restore(&mut st);
    step3_failover_tenant::step3_failover_tenant(&mut st);
}
