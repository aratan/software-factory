use serde::{Deserialize, Serialize};

/// Durable task lifecycle shared by the scheduler, agents, API and CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    Requested,
    Analyzing,
    Planned,
    AwaitingPlanApproval,
    Ready,
    Running,
    AwaitingReview,
    AwaitingOperatorApproval,
    Completed,
    Blocked,
    Failed,
    Cancelled,
    Paused,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "REQUESTED",
            Self::Analyzing => "ANALYZING",
            Self::Planned => "PLANNED",
            Self::AwaitingPlanApproval => "AWAITING_PLAN_APPROVAL",
            Self::Ready => "READY",
            Self::Running => "RUNNING",
            Self::AwaitingReview => "AWAITING_REVIEW",
            Self::AwaitingOperatorApproval => "AWAITING_OPERATOR_APPROVAL",
            Self::Completed => "COMPLETED",
            Self::Blocked => "BLOCKED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
            Self::Paused => "PAUSED",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "REQUESTED" => Self::Requested,
            "ANALYZING" => Self::Analyzing,
            "PLANNED" => Self::Planned,
            "AWAITING_PLAN_APPROVAL" => Self::AwaitingPlanApproval,
            "READY" => Self::Ready,
            "RUNNING" => Self::Running,
            "AWAITING_REVIEW" => Self::AwaitingReview,
            "AWAITING_OPERATOR_APPROVAL" => Self::AwaitingOperatorApproval,
            "COMPLETED" => Self::Completed,
            "BLOCKED" => Self::Blocked,
            "FAILED" => Self::Failed,
            "CANCELLED" => Self::Cancelled,
            "PAUSED" => Self::Paused,
            _ => return None,
        })
    }

    /// Rejects transitions that would bypass planning, review or operator gates.
    pub fn can_transition_to(self, next: Self) -> bool {
        use TaskStatus::*;
        matches!(
            (self, next),
            (Requested, Analyzing | Blocked | Cancelled)
                | (Analyzing, Planned | Blocked | Failed | Cancelled | Paused)
                | (Planned, AwaitingPlanApproval | Ready | Blocked | Cancelled)
                | (AwaitingPlanApproval, Ready | Planned | Blocked | Cancelled)
                | (Ready, Running | Blocked | Cancelled)
                | (Running, AwaitingReview | Blocked | Failed | Paused | Cancelled)
                | (AwaitingReview, AwaitingOperatorApproval | Running | Blocked | Failed)
                | (AwaitingOperatorApproval, Completed | Running | Blocked | Cancelled)
                | (Paused, Ready | Running | Cancelled | Blocked)
                | (Blocked, Analyzing | Ready | Cancelled)
                | (Failed, Analyzing | Cancelled)
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub repository: String,
    pub default_branch: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub objective: String,
    pub status: TaskStatus,
    pub created_at: i64,
    pub updated_at: i64,
}
