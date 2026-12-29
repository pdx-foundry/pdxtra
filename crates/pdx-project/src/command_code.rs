// Keep the wire names and the inventory used by CLI fixture tests together.
macro_rules! command_codes {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum CommandCode {
            $($variant,)+
            AnalysisFailed,
            AbsoluteDependencyPath,
            RedundantRuleOverride,
        }

        impl CommandCode {
            /// Errors that can end a command with status 2 or 4.
            pub const CONFIG_AND_OUTPUT: &[Self] = &[$(Self::$variant,)+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)+
                    Self::AnalysisFailed => "analysis-failed",
                    Self::AbsoluteDependencyPath => "absolute-dependency-path",
                    Self::RedundantRuleOverride => "redundant-rule-override",
                }
            }

            pub fn is_warning(self) -> bool {
                matches!(self, Self::AbsoluteDependencyPath | Self::RedundantRuleOverride)
            }
        }
    };
}

command_codes! {
    InvalidArguments => "invalid-arguments",
    InvalidProject => "invalid-project",
    InvalidDeployment => "invalid-deployment",
    InvalidInstallation => "invalid-installation",
    InvalidRules => "invalid-rules",
    InvalidRuleOverride => "invalid-rule-override",
    UnknownRulePath => "unknown-rule-path",
    InvalidDependency => "invalid-dependency",
    MissingDependency => "missing-dependency",
    UnreadableDependency => "unreadable-dependency",
    WatchFailed => "watch-failed",
    InstallFailed => "install-failed",
    OutputFailed => "output-failed",
}
