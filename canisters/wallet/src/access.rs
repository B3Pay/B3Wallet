//! Who may call what. A method that not everyone may call names one of these
//! guards. ic-cdk runs the guard before it decodes the arguments, and a refused
//! call is rejected with the guard's message, so a caller the wallet refuses
//! never gets it to decode anything.
//!
//! Anyone may call `claim`, `status` and `http_request`; once the wallet is
//! claimed, also `whoami` and `request_join`. Every other method is for
//! members only, except `ext_request`, which will have its own guard for
//! registered extensions. Of the members, only owners reject, owners,
//! proposers and operators propose, owners and approvers approve, owners,
//! approvers and operators execute, and viewers only read. Whoever asked to
//! join also executes its own join request once it is ready. An operator never
//! approves, rejects or confirms terms: it is the frontend's member (decision
//! 0018), and only the wallet's own page approves.

use crate::{Role, policy, storage};
use candid::Principal;

pub const NOT_CLAIMED: &str = "the wallet is not claimed yet";
pub const NOT_A_MEMBER: &str = "the caller is not a member of this wallet";
pub const NOT_AN_OWNER: &str = "only an owner can do this";
pub const NOT_AN_APPROVER: &str = "only an owner or an approver can do this";
pub const NOT_A_PROPOSER: &str = "only an owner, a proposer or an operator can do this";
pub const NOT_A_RUNNER: &str = "only an owner, an approver or an operator can do this";
pub const NOT_AN_OWNER_OR_OPERATOR: &str = "only an owner or an operator can do this";

/// Guard: the wallet has its first owner.
pub fn claimed() -> Result<(), String> {
    if storage::is_claimed() {
        Ok(())
    } else {
        Err(NOT_CLAIMED.to_string())
    }
}

/// Guard: the caller is a member, of any role.
pub fn member() -> Result<(), String> {
    require_member(ic_cdk::api::msg_caller())
}

/// Guard: the caller is an owner.
pub fn owner() -> Result<(), String> {
    require_owner(ic_cdk::api::msg_caller())
}

/// Guard: the caller is an owner or an approver.
pub fn approver() -> Result<(), String> {
    require_approver(ic_cdk::api::msg_caller())
}

/// Guard: the caller is an owner, a proposer or an operator.
pub fn proposer() -> Result<(), String> {
    require_proposer(ic_cdk::api::msg_caller())
}

/// Guard of `execute`: a runner, or whoever asked to join, for its own join
/// request. The wallet's page only approves, so the device that asked runs
/// the request once it is ready (decision 0018). The guard reads the action
/// id itself, since it runs before the arguments are decoded.
pub fn runner_or_joiner() -> Result<(), String> {
    let caller = ic_cdk::api::msg_caller();
    require_runner(caller).or_else(|refusal| {
        let id =
            candid::decode_one::<u64>(&ic_cdk::api::msg_arg_data()).map_err(|_| refusal.clone())?;
        match storage::action(id) {
            Some(pending) if pending.is_join_request() && pending.proposed_by == caller => Ok(()),
            _ => Err(refusal),
        }
    })
}

/// Whether `caller` may run an action that is ready.
pub fn require_runner(caller: Principal) -> Result<(), String> {
    require_role(
        caller,
        |role| matches!(role, Role::Owner | Role::Approver | Role::Operator),
        NOT_A_RUNNER,
    )
}

/// Guard: the caller is an owner or an operator: for the calls that move
/// nothing and call no canister the owners did not choose.
pub fn owner_or_operator() -> Result<(), String> {
    require_role(
        ic_cdk::api::msg_caller(),
        |role| matches!(role, Role::Owner | Role::Operator),
        NOT_AN_OWNER_OR_OPERATOR,
    )
}

fn require_member(caller: Principal) -> Result<(), String> {
    require_role(caller, |_| true, NOT_A_MEMBER)
}

fn require_owner(caller: Principal) -> Result<(), String> {
    require_role(caller, |role| role == Role::Owner, NOT_AN_OWNER)
}

fn require_approver(caller: Principal) -> Result<(), String> {
    require_role(caller, policy::approves, NOT_AN_APPROVER)
}

fn require_proposer(caller: Principal) -> Result<(), String> {
    require_role(
        caller,
        |role| matches!(role, Role::Owner | Role::Proposer | Role::Operator),
        NOT_A_PROPOSER,
    )
}

fn require_role(caller: Principal, allowed: fn(Role) -> bool, refusal: &str) -> Result<(), String> {
    claimed()?;
    match storage::member(caller) {
        None => Err(NOT_A_MEMBER.to_string()),
        Some(member) if allowed(member.role) => Ok(()),
        Some(_) => Err(refusal.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::StoredMember;

    fn user(seed: u8) -> Principal {
        Principal::self_authenticating([seed; 32])
    }

    fn add(id: Principal, role: Role) {
        storage::insert_member(
            id,
            StoredMember {
                role,
                label: "test".to_string(),
                added_at_ns: 0,
                added_by: None,
            },
        );
    }

    #[test]
    fn before_the_claim_everyone_is_refused() {
        assert_eq!(claimed(), Err(NOT_CLAIMED.to_string()));
        assert_eq!(require_member(user(1)), Err(NOT_CLAIMED.to_string()));
        assert_eq!(
            require_member(Principal::anonymous()),
            Err(NOT_CLAIMED.to_string())
        );
    }

    #[test]
    fn after_the_claim_only_members_pass() {
        add(user(1), Role::Viewer);
        assert_eq!(claimed(), Ok(()));
        assert_eq!(require_member(user(1)), Ok(()));
        assert_eq!(require_member(user(2)), Err(NOT_A_MEMBER.to_string()));
        assert_eq!(
            require_member(Principal::anonymous()),
            Err(NOT_A_MEMBER.to_string())
        );
    }

    #[test]
    fn each_role_passes_only_its_guards() {
        add(user(1), Role::Owner);
        add(user(2), Role::Approver);
        add(user(3), Role::Viewer);
        add(user(5), Role::Proposer);
        assert_eq!(require_owner(user(1)), Ok(()));
        assert_eq!(require_approver(user(1)), Ok(()));
        assert_eq!(require_proposer(user(1)), Ok(()));
        assert_eq!(require_owner(user(2)), Err(NOT_AN_OWNER.to_string()));
        assert_eq!(require_approver(user(2)), Ok(()));
        assert_eq!(require_proposer(user(2)), Err(NOT_A_PROPOSER.to_string()));
        assert_eq!(require_owner(user(3)), Err(NOT_AN_OWNER.to_string()));
        assert_eq!(require_approver(user(3)), Err(NOT_AN_APPROVER.to_string()));
        assert_eq!(require_proposer(user(3)), Err(NOT_A_PROPOSER.to_string()));
        assert_eq!(require_owner(user(5)), Err(NOT_AN_OWNER.to_string()));
        assert_eq!(require_approver(user(5)), Err(NOT_AN_APPROVER.to_string()));
        assert_eq!(require_proposer(user(5)), Ok(()));
        assert_eq!(require_owner(user(4)), Err(NOT_A_MEMBER.to_string()));
        assert_eq!(require_approver(user(4)), Err(NOT_A_MEMBER.to_string()));
        assert_eq!(require_proposer(user(4)), Err(NOT_A_MEMBER.to_string()));
    }
}
