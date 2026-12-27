// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The line about the app's update, above everything, and the version in Settings.

use iced::widget::{button, column, container, progress_bar, row, text};
use iced::{Alignment, Length};

use crate::app::{App, Msg};
use crate::app::{Checked, Stage, UpdateMsg as M};
use crate::theme;

use super::*;

fn action<'a>(label: &'a str, msg: M) -> button::Button<'a, Msg> {
    button(text(label).size(13))
        .padding([4, 12])
        .on_press(msg.into())
}

pub(super) fn line(app: &App) -> Option<El<'_>> {
    let accent = theme::accent(app.accent);
    let primary = |label, msg| action(label, msg).style(theme::primary(accent));
    let quiet = |label, msg| action(label, msg).style(theme::flat(false, 6.0));
    let updates = &app.updates;
    let offer = updates.offer.as_ref()?;
    let wait = app.update_wait().filter(|_| updates.asked);
    let says = |s: String| text(s).size(13).color(theme::t().text);
    let content = match &updates.stage {
        Stage::Idle if offer.file.is_none() => row![
            says(format!("Harmony {} is out.", offer.version)),
            primary("Download page", M::DownloadPage),
        ],
        Stage::Idle => {
            let words = match wait {
                Some(wait) => format!("{} Update when you are done.", wait.words()),
                None => "Update ready".to_owned(),
            };
            row![says(words), primary("Update", M::Start)]
        }
        Stage::Downloading { .. } => row![
            says("Downloading the update".to_owned()),
            container(progress_bar(0.0..=1.0, app.update_progress()).girth(6)).width(180),
            quiet("Cancel", M::Cancel),
        ],
        Stage::Ready(_) => {
            let words = wait.map_or("Restart when you are ready.", |w| w.words());
            row![
                says(format!("Update downloaded. {words}")),
                primary("Restart", M::Restart),
            ]
        }
        Stage::Restarting(_) => row![says("Restarting...".to_owned())],
        Stage::Failed(problem) => row![
            says(problem.words().to_owned()),
            primary("Try again", M::Start),
            quiet("Download page", M::DownloadPage),
        ],
    };
    Some(
        container(content.spacing(12).align_y(Alignment::Center))
            .padding([6, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .style(theme::bg(theme::t().bg_panel))
            .into(),
    )
}

/// The version, and "Check for updates" where this build can ask.
pub(super) fn about(app: &App) -> El<'_> {
    let built = crate::app::build_time().or_else(|| {
        let updater = app.updates.updater.as_ref()?;
        Some(updater.build_time)
    });
    let version = built.map_or_else(
        || format!("Version {}, own build", env!("CARGO_PKG_VERSION")),
        |time| {
            let days = i64::try_from(time / 86_400).unwrap_or(0);
            let (y, m, d) = crate::state::civil_from_days(days);
            format!("Version {}, {y}-{m:02}-{d:02}", env!("CARGO_PKG_VERSION"))
        },
    );
    let mut col = column![muted(version).size(12)].spacing(4);
    if app.updates.updater.is_some() {
        let checking = app.updates.checked == Some(Checked::Checking);
        col = col.push(
            button(text("Check for updates").size(13))
                .width(Length::Fill)
                .padding([6, 12])
                .on_press_maybe((!checking).then(|| M::CheckNow.into()))
                .style(theme::flat(false, 6.0)),
        );
        let said = app.updates.checked.map(|c| match c {
            Checked::Checking => "Checking...",
            Checked::Newest => "You have the newest version.",
            Checked::Failed => "Could not check for updates.",
        });
        if let Some(said) = said {
            col = col.push(muted(said).size(12));
        }
    }
    container(col).padding([0, 12]).into()
}
