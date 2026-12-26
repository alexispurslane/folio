//! Guided 3-step Substack onboarding modal (`ActiveOverlay::SubstackWizard`):
//! 1. `How it works` (local loopback bridge, drafts-only review, zero stored credentials)
//! 2. `Install extension` (Zen/Firefox `.xpi` or Chrome/Chromium unpacked folder synced to user data)
//! 3. `Connect` (browser auto-detection or manual Substack publication URL entry)

use super::integrations_ops::IntegrationsAction;
use super::substack_ops::{
    SUBSTACK_ADD_SUBMIT_ID, SUBSTACK_CONNECT_CANCEL_ID, SUBSTACK_DETECT_BROWSER_ID,
    SUBSTACK_NAME_INPUT_ID, SUBSTACK_URL_INPUT_ID, SUBSTACK_WIZARD_BACK_ID,
    SUBSTACK_WIZARD_BROWSER_CHROME_ID, SUBSTACK_WIZARD_BROWSER_GECKO_ID, SUBSTACK_WIZARD_CLOSE_ID,
    SUBSTACK_WIZARD_COPY_PATH_ID, SUBSTACK_WIZARD_DIALOG_ID, SUBSTACK_WIZARD_NEXT_ID,
    SUBSTACK_WIZARD_OPEN_FOLDER_ID, SUBSTACK_WIZARD_SKIP_ID, SUBSTACK_WIZARD_STEP_CONNECT_ID,
    SUBSTACK_WIZARD_STEP_INSTALL_ID, SUBSTACK_WIZARD_STEP_OVERVIEW_ID, SubstackBrowserKind,
    SubstackWizardState, SubstackWizardStep,
};
use super::{FolioApp, Message};
use crate::theme::ThemePalette;
use crate::{icons, kit};
use iced::widget::{Id, button, column, container, row, scrollable, space, text};
use iced::{Alignment, Border, Element, Length};

impl FolioApp {
    pub(super) fn view_substack_wizard_modal<'a>(
        &'a self,
        state: &'a SubstackWizardState,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(540.0);
        let pad = resp.modal_padding();
        let spacing: f32 = if resp.is_short_height() { 8.0 } else { 14.0 };
        let max_card_h = (resp.window_size.height - 16.0).max(180.0);
        let max_content_h =
            (max_card_h - f32::from(pad) * 2.0 - 5.0 * spacing - 108.0).max(60.0);

        let header = view_wizard_header(p);
        let step_bar = scrollable(view_wizard_step_bar(state.step, p))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::hidden(),
            ))
            .width(Length::Fill);
        let content = match state.step {
            SubstackWizardStep::Overview => view_step_overview(p),
            SubstackWizardStep::Install => view_step_install(state, p),
            SubstackWizardStep::Connect => self.view_step_connect(p),
        };
        let footer = view_wizard_footer(state.step, p, resp.is_phone_width());

        let body = column![
            header,
            step_bar,
            kit::hairline_h(p.border),
            container(scrollable(content).height(Length::Shrink))
                .width(Length::Fill)
                .max_height(max_content_h),
            kit::hairline_h(p.border),
            footer,
        ]
        .spacing(spacing);

        let card = container(body)
            .id(Id::new(SUBSTACK_WIZARD_DIALOG_ID))
            .width(Length::Fixed(card_w))
            .max_height(max_card_h)
            .padding(pad)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.28,
            self.motion.modal_appear.value(),
            Message::Integrations(IntegrationsAction::CancelSubstackConnectForm),
        )
    }

    fn view_step_connect(&self, p: ThemePalette) -> Element<'_, Message> {
        let in_flight = self.substack_ui.is_detect_in_flight();
        let detect_btn = kit::with_id(
            SUBSTACK_DETECT_BROWSER_ID,
            kit::primary_button(
                if in_flight {
                    "Detecting…"
                } else {
                    "Detect via browser"
                },
                Message::Integrations(IntegrationsAction::StartSubstackBrowserDetect),
                p,
            ),
        );

        let url_input = kit::text_field(
            "name.substack.com or custom domain",
            &self.substack_ui.url_input,
            |v| Message::Integrations(IntegrationsAction::SubstackUrlChanged(v)),
            p,
        )
        .id(Id::new(SUBSTACK_URL_INPUT_ID))
        .on_submit(Message::Integrations(
            IntegrationsAction::AddSubstackPublication,
        ));

        let name_input = kit::text_field(
            "Publication name (optional)",
            &self.substack_ui.name_input,
            |v| Message::Integrations(IntegrationsAction::SubstackNameChanged(v)),
            p,
        )
        .id(Id::new(SUBSTACK_NAME_INPUT_ID))
        .on_submit(Message::Integrations(
            IntegrationsAction::AddSubstackPublication,
        ));

        let mut col = column![
            text("Connect your Substack publication")
                .size(13.5)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            text("Folio opens your Substack dashboard in your browser and the extension sends back your publications.")
                .size(12.0)
                .color(kit::rgba(p.muted_ink)),
            row![detect_btn].align_y(Alignment::Center),
            row![
                kit::hairline_h(p.border),
                text("or enter manually")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
                kit::hairline_h(p.border),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            url_input,
            name_input,
        ]
        .spacing(10);

        if let Some(ref msg) = self.substack_ui.status_message {
            let col_rgba = if self.substack_ui.status_is_error {
                p.spell_error
            } else {
                p.muted_ink
            };
            col = col.push(text(msg).size(11.5).color(kit::rgba(col_rgba)));
        }

        col.into()
    }
}

fn view_wizard_header<'a>(p: ThemePalette) -> Element<'a, Message> {
    let close_btn = kit::with_id(
        SUBSTACK_WIZARD_CLOSE_ID,
        kit::icon_button(
            icons::CLOSE_SVG,
            14.0,
            false,
            Message::Integrations(IntegrationsAction::CancelSubstackConnectForm),
            p,
        ),
    );
    row![
        icons::icon_svg(icons::GLOBE_SVG, 16.0, kit::rgba(p.muted_ink)),
        text("Connect Substack")
            .size(15.0)
            .font(kit::ui_font_semibold())
            .color(kit::rgba(p.ink)),
        space::horizontal(),
        close_btn,
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn view_wizard_step_bar<'a>(active: SubstackWizardStep, p: ThemePalette) -> Element<'a, Message> {
    let steps = [
        (
            SubstackWizardStep::Overview,
            SUBSTACK_WIZARD_STEP_OVERVIEW_ID,
            "1. How it works",
        ),
        (
            SubstackWizardStep::Install,
            SUBSTACK_WIZARD_STEP_INSTALL_ID,
            "2. Install extension",
        ),
        (
            SubstackWizardStep::Connect,
            SUBSTACK_WIZARD_STEP_CONNECT_ID,
            "3. Connect",
        ),
    ];

    let mut bar = row![].spacing(6).align_y(Alignment::Center);
    for (step, id, label) in steps {
        let is_active = step == active;
        let btn = button(
            text(label)
                .size(11.5)
                .font(if is_active {
                    kit::ui_font_semibold()
                } else {
                    kit::ui_font()
                }),
        )
        .padding([5, 10])
        .style(move |_, status| kit::tab_toggle_style(is_active, status, p))
        .on_press(Message::Integrations(
            IntegrationsAction::SetSubstackWizardStep(step),
        ));
        bar = bar.push(kit::with_id(id, btn));
    }
    bar.into()
}

fn view_step_overview<'a>(p: ThemePalette) -> Element<'a, Message> {
    let items = [
        (
            icons::PEN_LINE_SVG,
            "Drafts only, never auto-published",
            "Folio creates or updates a Substack draft and opens it in your browser so you review and publish it yourself.",
        ),
        (
            icons::LINK_SVG,
            "Local loopback handoff",
            "Folio starts a one-shot 127.0.0.1 server with a single-use token inside a URL #fragment, which never leaves your browser.",
        ),
        (
            icons::SHIELD_CHECK_SVG,
            "No passwords or cookies stored",
            "Your Substack login stays inside your browser. Folio stores only your publication URL and saved draft links.",
        ),
    ];

    let mut col = column![
        text("Publish drafts through your browser")
            .size(13.5)
            .font(kit::ui_font_semibold())
            .color(kit::rgba(p.ink)),
        text("Substack has no public publishing API, so Folio uses a small local browser companion to send formatted drafts and images to your signed-in session.")
            .size(12.0)
            .color(kit::rgba(p.muted_ink)),
    ]
    .spacing(8);

    let mut points = column![].spacing(12);
    for (svg_bytes, title, desc) in items {
        let item = row![
            container(icons::icon_svg(svg_bytes, 16.0, kit::rgba(p.accent))).padding([2, 0]),
            column![
                text(title)
                    .size(12.0)
                    .font(kit::ui_font_semibold())
                    .color(kit::rgba(p.ink)),
                text(desc).size(11.5).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(2)
            .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Start);
        points = points.push(item);
    }

    col = col.push(container(points).padding([6, 0]));
    col.into()
}

fn view_step_install<'a>(state: &'a SubstackWizardState, p: ThemePalette) -> Element<'a, Message> {
    let browser_bar = view_browser_selector(state.browser, p);
    let xpi_signed = state.extension.as_ref().is_some_and(|e| e.xpi_signed);

    let instructions = match state.browser {
        SubstackBrowserKind::Gecko => view_gecko_instructions(xpi_signed, p),
        SubstackBrowserKind::Chromium => view_chromium_instructions(p),
    };

    let (open_label, copy_label, path_text) = match state.browser {
        SubstackBrowserKind::Gecko => (
            "Open extension folder",
            "Copy .xpi path",
            state
                .extension
                .as_ref()
                .map(|e| e.xpi_path.display().to_string()),
        ),
        SubstackBrowserKind::Chromium => (
            "Open chrome folder",
            "Copy folder path",
            state
                .extension
                .as_ref()
                .map(|e| e.chrome_dir.display().to_string()),
        ),
    };

    let mut actions = row![
        kit::with_id(
            SUBSTACK_WIZARD_OPEN_FOLDER_ID,
            kit::icon_label_button(
                icons::FOLDER_OPEN_SVG,
                open_label,
                Message::Integrations(IntegrationsAction::OpenSubstackExtensionFolder),
                p,
            ),
        ),
        kit::with_id(
            SUBSTACK_WIZARD_COPY_PATH_ID,
            kit::icon_label_button(
                icons::COPY_SVG,
                copy_label,
                Message::Integrations(IntegrationsAction::CopySubstackExtensionPath),
                p,
            ),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if let Some(ref feedback) = state.action_feedback {
        actions = actions.push(text(feedback).size(11.0).color(kit::rgba(p.accent)));
    }

    let mut col = column![
        text("Install the Folio Substack Bridge extension")
            .size(13.5)
            .font(kit::ui_font_semibold())
            .color(kit::rgba(p.ink)),
        browser_bar,
        instructions,
        actions,
    ]
    .spacing(10);

    if let Some(ref err) = state.extension_error {
        col = col.push(text(err).size(11.0).color(kit::rgba(p.spell_error)));
    } else if let Some(path_str) = path_text {
        let path_band = container(
            text(path_str)
                .size(10.5)
                .font(kit::ui_font_mono())
                .color(kit::rgba(p.muted_ink)),
        )
        .width(Length::Fill)
        .padding([7, 10])
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(kit::rgba(p.chrome_bg))),
            border: Border {
                color: kit::rgba(p.border),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..iced::widget::container::Style::default()
        });
        col = col.push(path_band);
    }

    col = col.push(
        text("Using a custom domain? Click the Folio extension icon in your browser toolbar to grant permission for that domain.")
            .size(11.0)
            .color(kit::rgba(p.muted_ink)),
    );

    col.into()
}

fn view_browser_selector<'a>(
    active: SubstackBrowserKind,
    p: ThemePalette,
) -> Element<'a, Message> {
    let gecko_active = active == SubstackBrowserKind::Gecko;
    let chrome_active = active == SubstackBrowserKind::Chromium;

    let gecko_btn = button(text("Zen / Firefox").size(11.5))
        .padding([5, 11])
        .style(move |_, status| kit::tab_toggle_style(gecko_active, status, p))
        .on_press(Message::Integrations(
            IntegrationsAction::SetSubstackWizardBrowser(SubstackBrowserKind::Gecko),
        ));

    let chrome_btn = button(text("Chrome / Chromium").size(11.5))
        .padding([5, 11])
        .style(move |_, status| kit::tab_toggle_style(chrome_active, status, p))
        .on_press(Message::Integrations(
            IntegrationsAction::SetSubstackWizardBrowser(SubstackBrowserKind::Chromium),
        ));

    row![
        kit::with_id(SUBSTACK_WIZARD_BROWSER_GECKO_ID, gecko_btn),
        kit::with_id(SUBSTACK_WIZARD_BROWSER_CHROME_ID, chrome_btn),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

fn view_gecko_instructions<'a>(xpi_signed: bool, p: ThemePalette) -> Element<'a, Message> {
    if xpi_signed {
        return view_numbered_steps(
            &[
                "Open about:addons in Zen Browser or Firefox.",
                "Open the gear menu and click Install Add-on From File, or drag the .xpi file onto the browser window.",
                "Choose folio-substack-bridge.xpi from the folder below. Mozilla signed this build, so it stays installed permanently.",
            ],
            p,
        );
    }
    view_numbered_steps(
        &[
            "This local build bundles an unsigned .xpi. For permanent install in Release Firefox, use a Mozilla-signed release build.",
            "To load immediately in any Firefox or Zen build, open about:debugging#/runtime/this-firefox, click Load Temporary Add-on, and choose folio-substack-bridge.xpi.",
            "In Zen, Firefox Developer Edition, or ESR with custom add-ons enabled, install permanently from about:addons -> gear menu -> Install Add-on From File.",
        ],
        p,
    )
}

fn view_chromium_instructions<'a>(p: ThemePalette) -> Element<'a, Message> {
    view_numbered_steps(
        &[
            "Open chrome://extensions (or brave://extensions) and enable Developer mode.",
            "Click Load unpacked and select the chrome folder below.",
            "Folio keeps that folder in your local data directory so it stays valid across AppImage exits and updates.",
        ],
        p,
    )
}

fn view_numbered_steps<'a>(steps: &[&'static str], p: ThemePalette) -> Element<'a, Message> {
    let mut col = column![].spacing(6);
    for (idx, line) in steps.iter().enumerate() {
        let num = format!("{}.", idx + 1);
        col = col.push(
            row![
                text(num)
                    .size(11.5)
                    .font(kit::ui_font_semibold())
                    .color(kit::rgba(p.accent)),
                text(*line)
                    .size(11.5)
                    .color(kit::rgba(p.ink))
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Start),
        );
    }
    col.into()
}

fn view_wizard_footer<'a>(
    step: SubstackWizardStep,
    p: ThemePalette,
    compact: bool,
) -> Element<'a, Message> {
    let cancel_btn = kit::with_id(
        SUBSTACK_CONNECT_CANCEL_ID,
        kit::subtle_button(
            "Cancel",
            Message::Integrations(IntegrationsAction::CancelSubstackConnectForm),
            p,
        ),
    );

    match step {
        SubstackWizardStep::Overview => row![
            kit::with_id(
                SUBSTACK_WIZARD_SKIP_ID,
                kit::subtle_button(
                    if compact {
                        "Skip to connect"
                    } else {
                        "Already installed? Skip to connect"
                    },
                    Message::Integrations(IntegrationsAction::SetSubstackWizardStep(
                        SubstackWizardStep::Connect,
                    )),
                    p,
                ),
            ),
            space::horizontal(),
            cancel_btn,
            kit::with_id(
                SUBSTACK_WIZARD_NEXT_ID,
                kit::primary_button(
                    if compact { "Next" } else { "Install extension" },
                    Message::Integrations(IntegrationsAction::SetSubstackWizardStep(
                        SubstackWizardStep::Install,
                    )),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
        SubstackWizardStep::Install => row![
            kit::with_id(
                SUBSTACK_WIZARD_BACK_ID,
                kit::secondary_button(
                    "Back",
                    Message::Integrations(IntegrationsAction::SetSubstackWizardStep(
                        SubstackWizardStep::Overview,
                    )),
                    p,
                ),
            ),
            space::horizontal(),
            cancel_btn,
            kit::with_id(
                SUBSTACK_WIZARD_NEXT_ID,
                kit::primary_button(
                    if compact { "Continue" } else { "Continue to connect" },
                    Message::Integrations(IntegrationsAction::SetSubstackWizardStep(
                        SubstackWizardStep::Connect,
                    )),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
        SubstackWizardStep::Connect => row![
            kit::with_id(
                SUBSTACK_WIZARD_BACK_ID,
                kit::secondary_button(
                    "Back",
                    Message::Integrations(IntegrationsAction::SetSubstackWizardStep(
                        SubstackWizardStep::Install,
                    )),
                    p,
                ),
            ),
            space::horizontal(),
            cancel_btn,
            kit::with_id(
                SUBSTACK_ADD_SUBMIT_ID,
                kit::secondary_button(
                    if compact { "Add" } else { "Add publication" },
                    Message::Integrations(IntegrationsAction::AddSubstackPublication),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    }
}
