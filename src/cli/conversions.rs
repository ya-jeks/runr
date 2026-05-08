use crate::cli::{KillScopeCli, KillSigCli};
use runr::http::dto::{KillScope, KillSignal};

impl From<KillSigCli> for KillSignal {
    fn from(sig: KillSigCli) -> Self {
        match sig {
            KillSigCli::Term => KillSignal::Term,
            KillSigCli::Kill => KillSignal::Kill,
            KillSigCli::Int => KillSignal::Int,
            KillSigCli::Hup => KillSignal::Hup,
        }
    }
}

impl From<KillScopeCli> for KillScope {
    fn from(scope: KillScopeCli) -> Self {
        match scope {
            KillScopeCli::Main => KillScope::Main,
            KillScopeCli::Group => KillScope::Group,
        }
    }
}
