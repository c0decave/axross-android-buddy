//! What a job is: its kind, priority, limits, deadline, cancel and exit
//! policies, idempotency key - and how it ended (exactly one [`Outcome`]).

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::cancel::CancelReason;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub u64);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The kind of work: each has its own per-phone and global limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Class {
    /// Short commands: mkdir, rename, force-stop, grant.
    Control,
    /// Reads: list, packages, info, details, network, certs, identity.
    Query,
    /// Pull, push, sync, backup, export, install (sync connections).
    Transfer,
    /// Gated changes: one per phone, never beside a phone write.
    Dangerous,
    /// The PC's file system (may hang on a network drive).
    LocalFs,
    /// CPU work: log filter, decoding for a preview.
    Cpu,
    /// Work of the old `Jobs::spawn`, not typed yet: the global limit only.
    Legacy,
    /// Long-lived streams and actors: a thread of their own, no limit.
    Stream,
}

impl Class {
    pub const ALL: [Class; 8] = [
        Class::Control,
        Class::Query,
        Class::Transfer,
        Class::Dangerous,
        Class::LocalFs,
        Class::Cpu,
        Class::Legacy,
        Class::Stream,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    /// Whether it runs on the worker pool (a stream has its own thread).
    pub fn pooled(self) -> bool {
        self != Class::Stream
    }
}

/// Lower runs first; a job waiting [`crate::sched::Limits::aging`] moves up
/// one level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Priority {
    Interactive = 0,
    Normal = 1,
    Background = 2,
    Bulk = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelPolicy {
    /// Dropped at any time (reads).
    Abortable,
    /// Cooperative, cleans up (transfers).
    Checkpoints,
    /// Cancellable until [`crate::runtime::JobCtx::commit`]; afterwards it
    /// runs to its end.
    UntilCommit,
}

/// What closing the program does to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitPolicy {
    /// Cancelled, and waited for (within the shutdown's limit).
    CancelAndWait,
    /// Left to finish (a change on the phone: the process exit ends it, as
    /// before).
    Detach,
}

/// A phone, as the scheduler keys it (S5 replaces it by `PhoneId`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PhoneTag(pub Arc<str>);

impl PhoneTag {
    pub fn new(s: &str) -> PhoneTag {
        PhoneTag(s.into())
    }
}

/// One question's key: a second yes (a double click, a re-submit) attaches
/// to the first job instead of running again.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdemKey {
    pub phone: Option<PhoneTag>,
    pub op: &'static str,
    /// Random, made when the question opens; never logged.
    pub client_ref: u128,
}

impl fmt::Debug for IdemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdemKey")
            .field("phone", &self.phone)
            .field("op", &self.op)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// Sync connections wanted (a transfer's lanes): granted between 1 and
    /// this, as the budgets allow.
    pub sync_conns: u8,
    /// It writes to the phone: never beside a Dangerous job there.
    pub phone_write: bool,
}

#[derive(Clone, Debug)]
pub struct JobSpec {
    /// A fixed vocabulary ("files.pull"), never content.
    pub label: &'static str,
    pub class: Class,
    pub priority: Priority,
    pub phone: Option<PhoneTag>,
    /// Wall clock from its start; None: limited by its calls' own limits.
    pub deadline: Option<Duration>,
    pub cancel: CancelPolicy,
    pub idem: Option<IdemKey>,
    pub needs: Needs,
    pub on_exit: ExitPolicy,
}

impl JobSpec {
    pub fn new(label: &'static str, class: Class) -> JobSpec {
        JobSpec {
            label,
            class,
            priority: Priority::Normal,
            phone: None,
            deadline: None,
            cancel: CancelPolicy::Abortable,
            idem: None,
            needs: Needs::default(),
            on_exit: ExitPolicy::CancelAndWait,
        }
    }

    pub fn priority(mut self, p: Priority) -> Self {
        self.priority = p;
        self
    }

    pub fn phone(mut self, p: PhoneTag) -> Self {
        self.phone = Some(p);
        self
    }

    pub fn deadline(mut self, d: Duration) -> Self {
        self.deadline = Some(d);
        self
    }

    pub fn cancel_policy(mut self, c: CancelPolicy) -> Self {
        self.cancel = c;
        self
    }

    pub fn idem(mut self, k: IdemKey) -> Self {
        self.idem = Some(k);
        self
    }

    pub fn needs(mut self, n: Needs) -> Self {
        self.needs = n;
        self
    }

    pub fn on_exit(mut self, e: ExitPolicy) -> Self {
        self.on_exit = e;
        self
    }
}

/// Why a job did not end well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobError {
    Cancelled(CancelReason),
    /// Past its deadline (an abandoned job ends so).
    TimedOut,
    /// Too much work queued: refused, never a hang.
    Busy,
    /// No thread could be started for it.
    SpawnFailed(String),
    Failed(String),
    /// An internal error, by place only (never its text).
    Panicked {
        at: Arc<str>,
    },
    /// It may have happened (cut after its commit): shown as "?", never
    /// retried.
    Unknown(String),
    /// The same question's job runs or ran already: this is that job.
    Attached(JobId),
    /// The runtime stopped before the job could end.
    Stopped,
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobError::Cancelled(_) => f.write_str("stopped"),
            JobError::TimedOut => f.write_str("took too long"),
            JobError::Busy => f.write_str("could not start: too much work is waiting"),
            JobError::SpawnFailed(e) => write!(f, "could not start: no thread left ({e})"),
            JobError::Failed(e) => f.write_str(e),
            JobError::Panicked { at } => write!(f, "stopped by an internal error at {at}"),
            JobError::Unknown(e) => write!(f, "may have happened: {e}"),
            JobError::Attached(id) => write!(f, "already asked (job {id})"),
            JobError::Stopped => f.write_str("the program is closing"),
        }
    }
}

impl std::error::Error for JobError {}

/// How a job ended: exactly one per job.
pub type Outcome = Result<(), JobError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    /// Past its commit: it can no longer be stopped.
    Committed,
    Done,
    Failed,
    Cancelled,
    TimedOut,
    /// Its thread was written off (still stuck); the outcome was given.
    Abandoned,
}

impl JobState {
    pub fn of(o: &Outcome) -> JobState {
        match o {
            Ok(()) => JobState::Done,
            Err(JobError::Cancelled(_)) => JobState::Cancelled,
            Err(JobError::TimedOut) => JobState::TimedOut,
            Err(_) => JobState::Failed,
        }
    }

    pub fn finished(self) -> bool {
        !matches!(
            self,
            JobState::Queued | JobState::Running | JobState::Committed
        )
    }
}

/// A row of the job table (for the panel, S4).
#[derive(Clone, Debug)]
pub struct JobRow {
    pub id: JobId,
    pub label: &'static str,
    pub class: Class,
    pub phone: Option<PhoneTag>,
    pub state: JobState,
    pub submitted: Instant,
    pub started: Option<Instant>,
    pub ended: Option<Instant>,
}

/// The scheduler's published state: what runs and waits, recent ends, the
/// pool.
#[derive(Clone, Debug, Default)]
pub struct JobTable {
    /// Queued and running jobs (by id), then the most recent finished ones.
    pub rows: Vec<JobRow>,
    pub queued: u32,
    pub running: u32,
    /// Jobs whose thread was written off and has not come back.
    pub abandoned: u32,
    pub pool_live: u32,
    pub pool_idle: u32,
    /// Stream threads running.
    pub streams: u32,
    /// Jobs ended since the start, and how many of them by a panic.
    pub finished: u64,
    pub panicked: u64,
    pub shutting_down: bool,
}

impl JobTable {
    pub fn row(&self, id: JobId) -> Option<&JobRow> {
        self.rows.iter().find(|r| r.id == id)
    }
}
