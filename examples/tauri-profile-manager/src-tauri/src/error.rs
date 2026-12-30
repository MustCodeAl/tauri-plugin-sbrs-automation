//! Shared error types for Tauri commands, browser sessions, profile windows,
//! and multi-login contexts.

use std::error::Error as StdError;

use seleniumbase_rs::SeleniumBaseError;
use serde::{Serialize, Serializer};
use thiserror::Error;

/// The step of starting a session that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Starting the browser, or reaching the WebDriver server.
    Launch,
    /// Applying the profile's identity: fingerprint, location, screen.
    Overrides,
    /// Setting the profile's saved cookies.
    Cookies,
    /// Opening the start page.
    Open,
}

impl Stage {
    /// The error code the REST API reports for this stage.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Launch => "LAUNCH_FAILED",
            Self::Overrides => "OVERRIDE_FAILED",
            Self::Cookies => "COOKIE_FAILED",
            Self::Open => "OPEN_FAILED",
        }
    }
}

/// A session that could not be started, and where it went wrong.
#[derive(Debug, Error)]
#[error("{error}")]
pub struct LaunchError {
    stage: Stage,
    #[source]
    error: Box<AppError>,
}

impl LaunchError {
    /// Which launch step failed.
    #[cfg(test)]
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// The REST API error code for the failing launch stage.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.stage.code()
    }

    /// Creates a launch failure with no underlying error value.
    #[cfg(test)]
    #[must_use]
    pub fn new(stage: Stage, message: impl Into<String>) -> Self {
        Self {
            stage,
            error: Box::new(AppError::msg(message)),
        }
    }

    pub(crate) fn with_source(
        stage: Stage,
        context: impl Into<String>,
        source: impl StdError + Send + Sync + 'static,
    ) -> Self {
        Self {
            stage,
            error: Box::new(AppError::with_source(context, source)),
        }
    }

    pub(crate) fn from_source(stage: Stage, source: impl Into<AppError>) -> Self {
        Self {
            stage,
            error: Box::new(source.into()),
        }
    }
}

/// Shared error type preserving underlying error sources across Tauri commands,
/// browser sessions, profile windows, and multi-login contexts.
#[derive(Debug, Error)]
pub enum AppError {
    /// A failure described by a standalone message without an underlying error.
    #[error("{0}")]
    Message(String),

    /// A contextualized failure wrapping an underlying error source.
    #[error("{context}: {source}")]
    Context {
        /// Human-readable operation context prefixed ahead of the cause.
        context: String,
        /// Underlying error preserved in the `std::error::Error::source` chain.
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },

    /// A wrapped underlying error displayed verbatim while preserving its source chain.
    #[error("{0}")]
    Source(#[source] Box<dyn StdError + Send + Sync>),

    /// A failure from `seleniumbase-rs`.
    #[error("{0}")]
    SeleniumBase(#[from] SeleniumBaseError),

    /// A session launch failure carrying its failing stage.
    #[error("{0}")]
    Launch(#[from] LaunchError),
}

impl AppError {
    /// Creates an error with a standalone message and no underlying source.
    #[must_use]
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// Creates an error combining `context` with an underlying error source.
    #[must_use]
    pub fn with_source(
        context: impl Into<String>,
        source: impl StdError + Send + Sync + 'static,
    ) -> Self {
        Self::Context {
            context: context.into(),
            source: Box::new(source),
        }
    }

    /// Wraps any `Send + Sync + 'static` error while preserving its source chain.
    #[must_use]
    pub fn from_source(source: impl StdError + Send + Sync + 'static) -> Self {
        Self::Source(Box::new(source))
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn app_error_preserves_sources_and_serializes_as_string() {
        let plain = AppError::msg("Profile not found");
        assert_eq!(plain.to_string(), "Profile not found");
        assert!(plain.source().is_none());
        assert_eq!(
            serde_json::to_string(&plain).expect("serialize message error"),
            "\"Profile not found\""
        );

        let contextual = AppError::with_source("cannot write", io::Error::other("disk full"));
        assert_eq!(contextual.to_string(), "cannot write: disk full");
        let root = contextual
            .source()
            .expect("contextual error must preserve source");
        assert_eq!(root.to_string(), "disk full");

        let wrapped = AppError::from_source(io::Error::other("broken pipe"));
        assert_eq!(wrapped.to_string(), "broken pipe");
        assert_eq!(
            wrapped
                .source()
                .expect("wrapped error must preserve source")
                .to_string(),
            "broken pipe"
        );

        let launch = LaunchError::with_source(
            Stage::Overrides,
            "Failed to apply referrer rules",
            io::Error::other("cdp closed"),
        );
        assert_eq!(launch.stage(), Stage::Overrides);
        assert_eq!(launch.code(), "OVERRIDE_FAILED");
        assert_eq!(
            launch.to_string(),
            "Failed to apply referrer rules: cdp closed"
        );
        let as_app = AppError::from(launch);
        assert_eq!(
            as_app
                .source()
                .expect("AppError::Launch preserves LaunchError source")
                .to_string(),
            "Failed to apply referrer rules: cdp closed"
        );
    }
}
