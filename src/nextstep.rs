//! What a failure says and what the user does next: no message ends in a
//! dead end. Every [`Msg`] has the text of what happened (`what`) and one
//! [`Next`] step - a button the page offers or a sentence that names the
//! way out. A test walks every failure of Fetch APK and checks it has one.

/// The step after a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// "Install tool...": the pinned apkeep is not there.
    InstallTool,
    /// "Sign in...": no account, or Google refused the token.
    SignIn,
    /// The terms box must be ticked first.
    AcceptTerms,
    /// "Export from phone": the Apps tab's Export APK, for a system that
    /// has no apkeep build.
    ExportFromPhone,
    /// The signer is shown and "Accept this signer and fetch again" offered.
    AcceptSigner,
    /// "Fetch again" (a network error, a time-out, a cancel).
    Retry,
    /// Change something the page names (the package, the folder).
    Fix(String),
    /// Something outside buddy the user does (update the system, accept
    /// Google's terms in a browser): the sentence says what.
    Outside(String),
}

/// One message to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msg {
    pub what: String,
    pub next: Next,
}

impl Msg {
    pub fn new(what: impl Into<String>, next: Next) -> Msg {
        Msg {
            what: what.into(),
            next,
        }
    }

    /// The one line the page shows: what happened and what to do.
    pub fn line(&self) -> String {
        let step = match &self.next {
            Next::InstallTool => "Next: press Install tool...".to_owned(),
            Next::SignIn => "Next: press Sign in...".to_owned(),
            Next::AcceptTerms => "Next: read the terms and tick the box.".to_owned(),
            Next::ExportFromPhone => {
                "Next: Export an app that is installed on a phone (Apps tab, Export APK)."
                    .to_owned()
            }
            Next::AcceptSigner => {
                "Next: compare the fingerprint, then accept the signer.".to_owned()
            }
            Next::Retry => "Next: press Fetch again.".to_owned(),
            Next::Fix(s) | Next::Outside(s) => format!("Next: {s}"),
        };
        format!("{} {step}", self.what)
    }

    /// Whether the message names a real next step (the no-dead-ends test).
    pub fn has_next(&self) -> bool {
        match &self.next {
            Next::Fix(s) | Next::Outside(s) => s.trim().len() >= 8,
            _ => true,
        }
    }
}
