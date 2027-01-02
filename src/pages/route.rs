use std::borrow::Cow;

use crate::t;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub enum Route {
    Onboarding(OnboardingRoute),
    Shell(ShellRoute),
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub enum OnboardingRoute {
    Language,
    Compliance,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub enum SettingsTab {
    General = 0,
    Runtime = 2,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub enum ShellRoute {
    Home,
    Instances,
    Catalog,
    Downloads,
    Accounts,
    Settings(Option<SettingsTab>),
}

const SHELL_ROUTES: [ShellRoute; 6] = [
    ShellRoute::Home,
    ShellRoute::Instances,
    ShellRoute::Catalog,
    ShellRoute::Downloads,
    ShellRoute::Accounts,
    ShellRoute::Settings(None),
];

impl ShellRoute {
    pub fn all() -> &'static [ShellRoute] {
        &SHELL_ROUTES
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Home => 0,
            Self::Instances => 1,
            Self::Catalog => 2,
            Self::Downloads => 3,
            Self::Accounts => 4,
            Self::Settings(_) => 5,
        }
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Home => t!("nav.home"),
            Self::Instances => t!("nav.instances"),
            Self::Catalog => t!("nav.catalog"),
            Self::Downloads => t!("nav.downloads"),
            Self::Accounts => t!("nav.accounts"),
            Self::Settings(_) => t!("nav.settings"),
        }
    }

    pub fn next(self) -> Self {
        let next_index = self.index().saturating_add(1).min(SHELL_ROUTES.len() - 1);
        SHELL_ROUTES[next_index]
    }

    pub fn previous(self) -> Self {
        let previous_index = self.index().saturating_sub(1);
        SHELL_ROUTES[previous_index]
    }
}
