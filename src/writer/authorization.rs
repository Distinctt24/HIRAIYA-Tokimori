//! Pure authorization predicates for the migration. Caller must obtain fresh
//! authoritative account and request state; this is not a storage/RBAC service.
use super::protocol::Operation;
use anyhow::{ensure, Result};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Intern,
    Supervisor,
    Admin,
}
#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    pub discord_id: String,
    pub role: Role,
    pub active: bool,
    pub can_edit_attendance: bool,
    pub onboarding_review: bool,
    pub supervisor_id: Option<String>,
}
pub fn authorize_account(
    op: Operation,
    actor: &Account,
    target: Option<&Account>,
    applicant_discord_id: Option<&str>,
) -> Result<()> {
    ensure!(actor.active, "inactive actor");
    use Operation::*;
    match op {
        TimeIn | TimeOut | ShiftBreakOut | ShiftLunchBreakOut | ShiftBreak1Out | ShiftBreak2Out
        | ShiftBreakIn | ShiftPause | ShiftResume | SubmitCorrection => {
            ensure!(actor.role == Role::Intern, "intern only");
            if let Some(t) = target {
                ensure!(t.id == actor.id, "foreign intern scope");
            }
        }
        ReviewCorrection | SupervisorAddSession | SupervisorEditSession => {
            ensure!(
                actor.role == Role::Supervisor && actor.can_edit_attendance,
                "supervisor edit permission required"
            );
            let t =
                target.ok_or_else(|| anyhow::anyhow!("missing authoritative target account"))?;
            ensure!(
                t.role == Role::Intern && t.supervisor_id.as_deref() == Some(actor.id.as_str()),
                "supervisor assignment revoked"
            );
        }
        AdminCreateUser | AdminUpdateUser | AdminUpdateHolidays | ActivateApprovedIntern => {
            ensure!(actor.role == Role::Admin, "admin only")
        }
        ReviewRegistrationRequest => {
            ensure!(
                actor.role == Role::Admin || actor.onboarding_review,
                "onboarding permission required"
            );
            let applicant = applicant_discord_id
                .ok_or_else(|| anyhow::anyhow!("missing authoritative applicant identity"))?;
            ensure!(
                actor.discord_id.trim() != applicant.trim(),
                "SELF_APPROVAL_FORBIDDEN"
            );
        }
        // These are privileged system commands in upstream. No account can impersonate
        // that trusted system path until signed system-origin admission is integrated.
        CreateRegistrationRequest | MarkRegistrationNotified => {
            anyhow::bail!("system-origin authorization not implemented")
        }
    }
    Ok(())
}
