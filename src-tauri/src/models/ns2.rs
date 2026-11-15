use serde::Deserialize;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ns2Emulator {
    Lichii,
    Eglantine,
}

impl Ns2Emulator {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lichii => "Lichii",
            Self::Eglantine => "Eglantine",
        }
    }

    pub(crate) fn slug(self) -> &'static str {
        match self {
            Self::Lichii => "lichii",
            Self::Eglantine => "eglantine",
        }
    }

    pub(crate) fn repository(self) -> &'static str {
        match self {
            Self::Lichii => "zortos293/Lichii",
            Self::Eglantine => "Eglantine-Community/Eglantine",
        }
    }
}
