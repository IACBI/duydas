//! The app: its state, what changes it, and what it looks like.

use std::fmt;
use std::path::PathBuf;
use std::time::Instant;

use duydas_client::calls::Talk;
use duydas_client::calls::held::{self, Key as Held};
use duydas_client::voice::{Config, Connected, Device};
use duydas_i18n::{Key, Localizer, UiLocale, args};
use duydas_proto::requests::HistoryMessage;
use duydas_toolkit::widgets::{
    ButtonStyle, PickList, Text, button, column, container, horizontal_rule, pick_list, row,
    scrollable, text, vertical_rule, wrap,
};
use duydas_toolkit::{
    self as toolkit, Alignment, AppCx, ColorScheme, Element, Length, Notice, Padding, Settings,
    Theme, Weight,
};
use duydas_ui::tokens::{space, text as type_scale};

use crate::backend::{Account, Command, Event, Private, Problem};
use crate::perf::Probe;
use crate::settings::{Appearance, Notices as Shown, Settings as Kept, Talk as Talks, Volumes};
use appearance::Appearances;
use conversation::{Conversation, Loudness};
use notices::{Change, Item, Notices};
use sign_in::Form;

mod appearance;
pub(crate) mod conversation;
mod ears;
mod icons;
mod initial;
pub(crate) mod logo;
mod manage;
mod notices;
mod sign_in;

const SIDEBAR_WIDTH: f32 = 260.0;
/// Of one part of the settings. In the window that opens at first, two are beside each other.
const SETTINGS_WIDTH: f32 = 370.0;
/// The panel with the user's own call scrolls beyond this. Half of the smallest window.
const TALLEST_CALL: f32 = 240.0;
/// In characters. With the number of messages below it, that is about what Windows takes.
const LONGEST_NOTICE: usize = 150;
const LONGEST_NAME_IN_NOTICE: usize = 32;

pub(crate) struct App {
    l10n: Localizer,
    /// What the user set in the system.
    scheme: Option<ColorScheme>,
    /// For that and what they chose here.
    theme: Theme,
    languages: Vec<Language>,
    kept: Kept,
    ways: Vec<Way>,
    looks: logo::Looks,
    appearances: Appearances,
    /// The devices for calls that are connected, and the lists of them.
    connected: Connected,
    microphones: Vec<Choice>,
    speakers: Vec<Choice>,
    /// Who decides on the key to talk here, and the list of what the user can choose.
    keys: held::Choice,
    talks: Vec<Talking>,
    /// How loud the user can hear someone.
    loudness: Vec<Loudness>,
    notices: Notices,
    /// Starts the thread that has the session.
    connect: Option<Connect>,
    /// To that thread. `None` if there is none.
    commands: Option<Commands>,
    screen: Screen,
    probe: Option<Probe>,
}

/// Starts what does the commands and sends [`Message::Backend`].
pub(crate) type Connect = Box<dyn FnOnce(toolkit::Sender<Message>) -> Option<Commands>>;

/// Has a command done. The thread ends when this is gone.
pub(crate) type Commands = Box<dyn Fn(Command)>;

enum Screen {
    /// The session of the last start is being read.
    Opening,
    /// Another app of this user runs.
    AlreadyOpen,
    SignIn(Box<Form>),
    Conversation(Box<Conversation>),
    /// They wanted to sign out, but there are messages that would be lost.
    Leaving(Box<Conversation>),
    /// The system's store may ask the user first.
    SigningOut,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Language(UiLocale),
    ColorScheme(Option<ColorScheme>),
    Notices(Shown),
    /// The user chose how the logo looks.
    Logo(logo::Look),
    /// The user chose how the app looks.
    Appearance(Appearance),
    /// The user chose this microphone for calls, or `None` for that of the system.
    Microphone(Option<String>),
    Speakers(Option<String>),
    /// The user chose when the others hear them in calls.
    Talk(Talks),
    Focused(bool),
    NoticeChosen,
    Conversation(conversation::Message),
    SignIn(sign_in::Message),
    SignOut,
    /// Stays signed in after all.
    Stay,
    Close,
    Backend(Event),
}

/// A language as the pick list shows it: by its own name.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Language(UiLocale);

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.autonym())
    }
}

/// What notices show, in the user's language.
#[derive(Debug, Clone, PartialEq)]
struct Way(Shown, String);

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

/// When the others hear the user, in their language.
#[derive(Debug, Clone, PartialEq)]
struct Talking(Talks, String);

impl fmt::Display for Talking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

/// What the user calls this key.
fn key_name(l: &Localizer, key: Held) -> String {
    match key {
        Held::F(number) => format!("F{number}"),
        Held::RightControl => l.tr(Key::KeyRightControl),
        _ => l.tr(Key::KeyScrollLock),
    }
}

/// What there is to choose from. A key that is not on this system stays there and says so.
fn talks(l: &Localizer, keys: &held::Choice, chosen: Talks) -> Vec<Talking> {
    let hold = |key| {
        let name = key_name(l, key);
        let said = l.tr_args(Key::TalkHold, &args!(key = name));
        Talking(Talks::Held(Some(key)), said)
    };
    let mut all = vec![Talking(Talks::Always, l.tr(Key::TalkAlways))];
    match keys {
        held::Choice::Keys(keys) => all.extend(keys.iter().copied().map(hold)),
        held::Choice::System => {
            // The key of another system is what the user is offered here.
            let key = match chosen {
                Talks::Held(key) => key,
                Talks::Always => None,
            };
            all.push(Talking(Talks::Held(key), l.tr(Key::TalkHoldSystem)));
        }
    }
    if !all.iter().any(|it| it.0 == chosen) {
        all.push(Talking(chosen, l.tr(Key::TalkNoKey)));
    }
    all
}

/// A device for calls, by what the system calls it.
#[derive(Debug, Clone, PartialEq)]
struct Choice {
    /// `None` for whichever is the default at the time.
    id: Option<String>,
    name: String,
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// The devices to choose from. One that was chosen stays there when it is not connected.
fn choices(l: &Localizer, connected: Option<&Vec<Device>>, chosen: Option<&String>) -> Vec<Choice> {
    // If the system does not tell, it may be there, and is tried.
    let away = match connected {
        Some(_) => Key::DeviceAway,
        None => Key::DeviceChosen,
    };
    let connected = connected.map_or(&[][..], Vec::as_slice);
    let default = connected.iter().find(|device| device.default);
    let default = default.map_or_else(
        || l.tr(Key::DeviceDefault),
        |device| {
            let name = args!(name = device.name.as_str());
            l.tr_args(Key::DeviceDefaultNamed, &name)
        },
    );
    let default = Choice {
        id: None,
        name: default,
    };
    let chosen_one = chosen.filter(|id| !connected.iter().any(|device| device.id == **id));
    let away = chosen_one.map(|id| Choice {
        id: Some(id.clone()),
        name: l.tr(away),
    });
    let connected = connected.iter().map(|device| Choice {
        id: Some(device.id.clone()),
        name: device.name.clone(),
    });
    [default].into_iter().chain(connected).chain(away).collect()
}

fn ways(l: &Localizer) -> Vec<Way> {
    let name = |shown| match shown {
        Shown::Text => Key::NoticesText,
        Shown::Count => Key::NoticesCount,
        Shown::Nothing => Key::NoticesOff,
    };
    let way = |shown| Way(shown, l.tr(name(shown)));
    Shown::ALL.map(way).into()
}

/// What stands above the content of a screen in the middle of the window.
#[derive(Clone, Copy)]
enum Head {
    Welcome,
    /// The same, but small: the button of a form is to be in sight.
    Form,
    Says(Key),
}

impl App {
    /// `l10n` is for the language that is kept, or else for that of the system. `keys` are those to
    /// talk with.
    pub(crate) fn new(
        l10n: Localizer,
        kept: Kept,
        keys: held::Choice,
        connect: Connect,
        probe: Option<Probe>,
    ) -> Self {
        let mut app = Self {
            scheme: None,
            theme: kept.appearance.theme(None),
            kept,
            ways: ways(&l10n),
            looks: logo::Looks::all(&l10n),
            appearances: Appearances::all(&l10n),
            loudness: Loudness::all(&l10n),
            notices: Notices::default(),
            l10n,
            languages: UiLocale::selectable().into_iter().map(Language).collect(),
            connect: Some(connect),
            commands: None,
            screen: Screen::Opening,
            probe,
            connected: Connected::default(),
            microphones: Vec::new(),
            speakers: Vec::new(),
            keys,
            talks: Vec::new(),
        };
        app.list_devices();
        app.list_talks();
        app
    }

    fn list_devices(&mut self) {
        let (l, chosen) = (&self.l10n, &self.kept.devices);
        let connected = &self.connected;
        self.microphones = choices(
            l,
            connected.microphones.as_ref(),
            chosen.microphone.as_ref(),
        );
        self.speakers = choices(l, connected.speakers.as_ref(), chosen.speakers.as_ref());
    }

    fn list_talks(&mut self) {
        self.talks = talks(&self.l10n, &self.keys, self.kept.talk);
    }

    /// Has calls go as the user chose, and gives what the call that they are in needs for that.
    fn use_talk(&mut self) -> Option<Command> {
        let l = &self.l10n;
        let (talk, name) = match self.kept.talk {
            Talks::Always => (Talk::Open, None),
            Talks::Held(key) => {
                let purpose = l.tr(Key::TalkPurpose);
                let is_ours = matches!(self.keys, held::Choice::Keys(_));
                let name = key.filter(|_| is_ours).map(|key| key_name(l, key));
                (Talk::Held { key, purpose }, name)
            }
        };
        match &mut self.screen {
            Screen::Conversation(it) | Screen::Leaving(it) => it.use_talk(talk, name),
            _ => None,
        }
    }

    /// The user chose others for calls. A call that they are in goes on with those.
    fn choose_devices(&mut self, devices: Config, cx: &mut AppCx<'_, Message>) {
        self.kept.devices = devices.clone();
        self.keep();
        self.list_devices();
        let Screen::Conversation(conversation) = &mut self.screen else {
            return;
        };
        let command = conversation.use_devices(devices);
        for alert in conversation.take_alerts(&self.l10n) {
            cx.announce(alert);
        }
        if let Some(command) = command {
            self.ask(command, cx);
        }
    }

    pub(crate) fn settings(&self) -> Settings {
        Settings {
            title: self.l10n.tr(Key::AppName),
            language: Some(self.l10n.ui_locale().tag().to_owned()),
            icon: Some((&logo::FACE, logo::ON_LIGHT, logo::ON_DARK)),
            ..Settings::default()
        }
    }

    fn ask(&mut self, command: Command, cx: &mut AppCx<'_, Message>) {
        match &self.commands {
            // It takes none any more if another app runs, and tells that itself.
            Some(commands) => commands(command),
            None => self.hear(Event::SignedOut(Some(Problem::System)), cx),
        }
    }

    /// Keeps what the user chose for the next start.
    fn keep(&self) {
        if let Some(commands) = &self.commands {
            commands(Command::Keep(self.kept.clone()));
        }
    }

    /// Brings the notice up to date.
    fn notify(&mut self, is_quiet: bool, change: Change, cx: &mut AppCx<'_, Message>) {
        let notice = self.notices.notice(&self.l10n, self.kept.notices);
        cx.notify(notice.map(|notice| Notice {
            is_quiet,
            is_only_count: change == Change::Count,
            ..notice
        }));
    }

    /// The notice that is there may say something else now.
    fn say_anew(&mut self, cx: &mut AppCx<'_, Message>) {
        let is_there = self.notices.is_there();
        if self.kept.notices == Shown::Nothing {
            self.notices.clear();
        }
        if is_there {
            self.notify(true, Change::Message, cx);
        }
    }

    fn arrived(
        &mut self,
        channel_id: u64,
        message: &HistoryMessage,
        is_answer: bool,
        cx: &mut AppCx<'_, Message>,
    ) {
        let (Screen::Conversation(conversation) | Screen::Leaving(conversation)) = &self.screen
        else {
            return;
        };
        if self.kept.notices == Shown::Nothing {
            return;
        }
        let name = |name: &str| conversation::one_line(name, LONGEST_NAME_IN_NOTICE);
        let item = Item {
            channel_id,
            sequence: message.sequence,
            author: name(&conversation::author(&self.l10n, message)),
            channel: conversation.channel_name(channel_id).map(name),
            start: conversation::one_line(&conversation::files::gist_of(message), LONGEST_NOTICE),
            is_answer,
        };
        if self.notices.arrived(item) {
            let is_quiet = self.notices.is_quiet(Instant::now());
            self.notify(is_quiet, Change::Message, cx);
        }
    }

    /// The user comes back to what the notice was about. The window is there already.
    fn follow_notice(&mut self, cx: &mut AppCx<'_, Message>) {
        let Some(channel_id) = self.notices.take_lead() else {
            return;
        };
        let Screen::Conversation(conversation) = &mut self.screen else {
            return;
        };
        // Those are shown only once.
        if conversation.has_recovery_codes() || conversation.channel_name(channel_id).is_none() {
            return;
        }
        conversation.go_to_end();
        self.converse(conversation::Message::Show(channel_id), cx);
    }

    fn hear(&mut self, event: Event, cx: &mut AppCx<'_, Message>) {
        let change = match &event {
            Event::SignedOut(_) | Event::NewLogs => self.notices.clear().then_some(Change::Message),
            Event::Left(id) => self.notices.take_back(|item| item.channel_id == *id),
            Event::Deleted {
                channel_id,
                sequence,
            } => {
                let gone = (*channel_id, *sequence);
                (self.notices).take_back(|item| (item.channel_id, item.sequence) == gone)
            }
            Event::Channels(channels) => {
                // A list from before the user came into a channel does not have that one yet.
                let was_there = |id| match &self.screen {
                    Screen::Conversation(it) | Screen::Leaving(it) => it.channel_name(id).is_some(),
                    _ => false,
                };
                let is_there = |id| channels.iter().any(|c| c.id == id);
                self.notices
                    .take_back(|item| was_there(item.channel_id) && !is_there(item.channel_id))
            }
            _ => None,
        };
        if let Some(change) = change {
            self.notify(true, change, cx);
        }
        match event {
            Event::Arrived {
                channel_id,
                message,
                is_answer,
            } => self.arrived(channel_id, &message, is_answer, cx),
            Event::Connected(connected) => {
                self.connected = connected;
                self.list_devices();
            }
            Event::RunsAlready => {
                self.screen = Screen::AlreadyOpen;
                cx.announce(self.l10n.tr(Key::AlreadyOpenHeading));
            }
            Event::SignedIn(account) => {
                if let Screen::SignIn(form) = &mut self.screen
                    && form.is_unwanted()
                {
                    form.signed_in_late();
                    return self.ask(Command::SignOut, cx);
                }
                cx.announce(self.signed_in_as(&account));
                let mut conversation = Conversation::new(account);
                // They are in no call yet.
                conversation.use_devices(self.kept.devices.clone());
                let Account { name, server, .. } = &conversation.account;
                let volumes = self.kept.volumes.for_user(server, name);
                conversation.use_volumes(volumes);
                self.screen = Screen::Conversation(Box::new(conversation));
                self.use_talk();
            }
            Event::SignedOut(problem) => {
                let form = match &mut self.screen {
                    // What was typed stays.
                    Screen::SignIn(form) => {
                        form.answered(problem);
                        None
                    }
                    // They did not want to sign out, and most of them come back.
                    Screen::Conversation(conversation) if problem == Some(Problem::SessionOver) => {
                        let may_be_new = conversation.may_have_new_password();
                        Some(Form::come_back(&conversation.account, may_be_new))
                    }
                    _ => {
                        let mut form = Form::new();
                        form.answered(problem);
                        Some(form)
                    }
                };
                if let Some(form) = form {
                    self.screen = Screen::SignIn(Box::new(form));
                }
                if let Screen::SignIn(form) = &self.screen
                    && let Some(trouble) = form.trouble(&self.l10n)
                {
                    cx.announce(trouble);
                }
            }
            event => {
                let (Screen::Conversation(conversation) | Screen::Leaving(conversation)) =
                    &mut self.screen
                else {
                    return;
                };
                let trouble = conversation.trouble(&self.l10n);
                let had_codes = conversation.has_recovery_codes();
                let command = conversation.hear(event);
                conversation.settle_side();
                let now = conversation.trouble(&self.l10n);
                if now != trouble {
                    cx.announce(now.unwrap_or_else(|| self.l10n.tr(Key::Online)));
                }
                for alert in conversation.take_alerts(&self.l10n) {
                    cx.announce(alert);
                }
                let is_nothing_lost = !conversation.would_lose();
                let are_codes_new = !had_codes && conversation.has_recovery_codes();
                if let Some(command) = command {
                    self.ask(command, cx);
                }
                if are_codes_new && matches!(self.screen, Screen::Leaving(_)) {
                    cx.announce(self.l10n.tr(Key::SignOutCodes));
                }
                // Nothing would be lost any more.
                if is_nothing_lost && matches!(self.screen, Screen::Leaving(_)) {
                    self.sign_out(cx);
                }
            }
        }
    }

    fn converse(&mut self, message: conversation::Message, cx: &mut AppCx<'_, Message>) {
        let is_leaving = matches!(self.screen, Screen::Leaving(_));
        let conversation = match &mut self.screen {
            Screen::Conversation(conversation) => conversation,
            // The dialog may still have been open, and the call goes on.
            Screen::Leaving(conversation)
                if matches!(
                    message,
                    conversation::Message::Chosen(_)
                        | conversation::Message::JoinCall(_)
                        | conversation::Message::LeaveCall
                        | conversation::Message::Mute
                ) =>
            {
                conversation
            }
            _ => return,
        };
        let was_shown = (conversation.shown, conversation.page(&self.l10n));
        let is_volume = matches!(message, conversation::Message::Volume(..));
        let command = conversation.update(message);
        conversation.settle_side();
        if is_leaving {
            // The keys stay with the question.
            conversation.settle_call_keys();
        }
        // If the session is not kept, nothing is to say later whom they were with.
        let is_kept = is_volume && conversation.account.is_kept;
        let volumes = is_kept.then(|| conversation.volumes().clone());
        let page = conversation.page(&self.l10n);
        if (conversation.shown, &page) != (was_shown.0, &was_shown.1)
            && let Some(title) = page.or_else(|| conversation.title())
        {
            cx.announce(title);
        }
        if let Some(copy) = conversation.take_copy() {
            cx.copy(copy, |is_there| {
                manage::manage(manage::Message::Copied(is_there))
            });
        }
        if conversation.take_asks_for_files() {
            cx.choose_files(self.l10n.tr(Key::ComposerAttach), |files| {
                Message::Conversation(conversation::Message::Chosen(files.map(Private)))
            });
        }
        for alert in conversation.take_alerts(&self.l10n) {
            cx.announce(alert);
        }
        if let Some(volumes) = volumes {
            self.kept.volumes = volumes;
            self.keep();
        }
        if let Some(command) = command {
            self.ask(command, cx);
        }
    }

    /// Asks first if something would be lost.
    fn sign_out(&mut self, cx: &mut AppCx<'_, Message>) {
        self.screen = match std::mem::replace(&mut self.screen, Screen::SigningOut) {
            Screen::Conversation(mut conversation) if conversation.would_lose() => {
                conversation.settle_call_keys();
                for lost in self.would_be_lost(&conversation) {
                    cx.announce(lost);
                }
                Screen::Leaving(conversation)
            }
            _ => {
                if self.notices.clear() {
                    self.notify(true, Change::Message, cx);
                }
                if self.kept.volumes != Volumes::default() {
                    self.kept.volumes = Volumes::default();
                    self.keep();
                }
                self.ask(Command::SignOut, cx);
                return;
            }
        };
    }

    fn would_be_lost(&self, conversation: &Conversation) -> Vec<String> {
        let l = &self.l10n;
        let count = i64::try_from(conversation.unsent()).unwrap_or(i64::MAX);
        let unsent = (count > 0).then(|| {
            let shown = l.format_integer(count);
            l.tr_args(Key::SignOutUnsent, &args!(count = count, countText = shown))
        });
        let has_codes = conversation.has_recovery_codes();
        let codes = has_codes.then(|| l.tr(Key::SignOutCodes));
        unsent.into_iter().chain(codes).collect()
    }

    fn sign_in(&mut self, message: sign_in::Message, cx: &mut AppCx<'_, Message>) {
        let Screen::SignIn(form) = &mut self.screen else {
            return;
        };
        let is_sent = matches!(message, sign_in::Message::Submit);
        if let Some(command) = form.update(message) {
            if is_sent {
                cx.announce(self.l10n.tr(Key::SigningIn));
            }
            self.ask(command, cx);
        } else if is_sent && let Some(trouble) = form.trouble(&self.l10n) {
            cx.announce(trouble);
        }
    }

    fn signed_in_as(&self, account: &Account) -> String {
        let account = args!(
            name = account.name.as_str(),
            server = account.server.as_str()
        );
        self.l10n.tr_args(Key::SignedInAs, &account)
    }

    fn languages(&self) -> PickList<'_, Language, Message> {
        let l = &self.l10n;
        pick_list(&self.languages, Some(Language(l.ui_locale())), |language| {
            Message::Language(language.0)
        })
        .label(l.tr(Key::SettingsLanguage))
        .width(Length::Fill)
    }

    fn notice_ways(&self) -> PickList<'_, Way, Message> {
        let shown = self.kept.notices;
        let chosen = self.ways.iter().find(|way| way.0 == shown).cloned();
        pick_list(&self.ways, chosen, |way| Message::Notices(way.0))
            .label(self.l10n.tr(Key::SettingsNotices))
            .width(Length::Fill)
    }

    /// The devices for calls, each list with its name above it.
    fn devices(&self) -> [Element<'_, Message>; 6] {
        type Choose = fn(Option<String>) -> Message;
        let list = |choices, chosen: &Option<String>, key, choose: Choose| {
            let choices: &Vec<Choice> = choices;
            let shown = choices.iter().find(|it| it.id == *chosen).cloned();
            pick_list(choices, shown, move |choice| choose(choice.id))
                .label(self.l10n.tr(key))
                .width(Length::Fill)
        };
        let chosen = &self.kept.devices;
        let microphones = list(
            &self.microphones,
            &chosen.microphone,
            Key::SettingsMicrophone,
            Message::Microphone,
        );
        let speakers = list(
            &self.speakers,
            &chosen.speakers,
            Key::SettingsSpeakers,
            Message::Speakers,
        );
        let talk = self.talks.iter().find(|it| it.0 == self.kept.talk).cloned();
        let talks = pick_list(&self.talks, talk, |talk| Message::Talk(talk.0))
            .label(self.l10n.tr(Key::SettingsTalk))
            .width(Length::Fill);
        [
            self.caption(Key::SettingsMicrophone).into(),
            microphones.into(),
            self.caption(Key::SettingsSpeakers).into(),
            speakers.into(),
            self.caption(Key::SettingsTalk).into(),
            talks.into(),
        ]
    }

    fn caption(&self, key: Key) -> Text<'static> {
        text(self.l10n.tr(key))
            .size(type_scale::CAPTION)
            .color(self.theme.text_muted)
    }

    fn sidebar<'a>(&'a self, conversation: &'a Conversation) -> Element<'a, Message> {
        let l = &self.l10n;
        let heading = text(l.tr(Key::ChannelsHeading))
            .size(type_scale::CAPTION)
            .color(self.theme.text_muted)
            .heading(2)
            .weight(Weight::Semibold);
        // In line with the names below it.
        let heading = container(heading).padding(Padding::symmetric(space::XS, space::MD));
        let rows = if let Some(list) = conversation.long_list(l, self.theme, &self.loudness) {
            let heading = container(heading).padding(Padding {
                bottom: space::SM,
                ..Padding::all(space::MD)
            });
            let rows = [heading.into(), list.key("channels")];
            let rows = column(rows).width(Length::Fill).height(Length::Fill);
            Element::from(rows).key("long-rows")
        } else {
            let channels = conversation.list(l, self.theme, &self.loudness);
            let manage = conversation
                .buttons(l)
                .map(|buttons| [horizontal_rule().into(), buttons.key("manage")]);
            let rows = [heading.into(), channels.key("channels")];
            let rows = column(rows.into_iter().chain(manage.into_iter().flatten()))
                .spacing(space::SM)
                .padding(space::MD)
                .width(Length::Fill);
            let rows = scrollable(rows).width(Length::Fill).height(Length::Fill);
            Element::from(rows).key("rows")
        };
        // With all that can be wrong with it, it is not to take the room of the rest.
        let own_call = self.own_call(conversation).map(|call| {
            let call = scrollable(call).width(Length::Fill).height(Length::Shrink);
            let call = container(call).width(Length::Fill).max_height(TALLEST_CALL);
            let call = column([horizontal_rule().into(), call.into()]).width(Length::Fill);
            Element::from(call).key("call")
        });
        let own_call = own_call.into_iter();
        let name = text(l.tr(Key::AppName))
            .size(type_scale::TITLE)
            .weight(Weight::Semibold);
        let brand = row([
            logo::logo(self.kept.logo, self.theme, 28.0)
                .moves(conversation.is_connecting())
                .into(),
            name.into(),
        ])
        .spacing(space::SM)
        .align_items(Alignment::Center);
        // In line with the names of the channels.
        let brand = container(brand).padding(Padding {
            left: space::XL,
            bottom: space::XS,
            ..Padding::all(space::MD)
        });
        let parts = [brand.into(), rows]
            .into_iter()
            .chain(own_call)
            .chain([horizontal_rule().into(), self.own_name(conversation)]);
        container(column(parts).width(Length::Fill).height(Length::Fill))
            .background(self.theme.panel)
            .width(SIDEBAR_WIDTH)
            .height(Length::Fill)
            .into()
    }

    /// Who the user is here, and the way to the settings.
    fn own_name<'a>(&self, conversation: &'a Conversation) -> Element<'a, Message> {
        let l = &self.l10n;
        let account = &conversation.account;
        let name = text(account.name.as_str())
            .weight(Weight::Semibold)
            .width(Length::Fill);
        let open = manage::Message::Open(manage::Page::Settings);
        let mut settings = icons::alone(&icons::SETTINGS, l.tr(Key::SettingsTitle))
            .style(if conversation.is_in_settings() {
                ButtonStyle::RowOpen
            } else {
                ButtonStyle::Row
            })
            .on_press(manage::manage(open))
            .padding(Padding::symmetric(space::SM, space::MD));
        if let Some(revision) = conversation.settings_focus() {
            settings = settings.focus(revision);
        }
        let disc = initial::initial(l, self.theme, &account.name, initial::MEDIUM, false);
        let line = row([disc, name.into(), settings.into()])
            .spacing(space::SM)
            .align_items(Alignment::Center)
            .width(Length::Fill);
        let not_kept = (!account.is_kept).then(|| self.caption(Key::SessionNotKept).into());
        let all = [Element::from(line).key("line")]
            .into_iter()
            .chain(not_kept);
        let all = column(all).spacing(space::XS).width(Length::Fill);
        // In line with the names of the channels.
        let padding = Padding {
            left: space::XL,
            ..Padding::all(space::MD)
        };
        Element::from(all.padding(padding)).key("own-name")
    }

    /// What the user can choose for the app and their account.
    fn choices<'a>(&'a self, conversation: &'a Conversation) -> Element<'a, Message> {
        let l = &self.l10n;
        let part = |key, rows: Vec<Element<'a, Message>>| {
            let heading = text(l.tr(key)).heading(2).weight(Weight::Semibold);
            let rows = [heading.into()].into_iter().chain(rows);
            let rows = column(rows).spacing(space::SM).width(Length::Fill);
            let rows = container(rows).max_width(SETTINGS_WIDTH);
            Element::from(rows.width(Length::Fill)).key(key.id())
        };
        let calls = conversation.has_calls();
        let calls = calls.then(|| part(Key::SettingsCalls, self.devices().into()));
        let general = vec![
            self.caption(Key::SettingsNotices).into(),
            self.notice_ways().into(),
            self.caption(Key::SettingsLanguage).into(),
            self.languages().into(),
        ];
        let captioned = |lists: [(Key, Element<'a, Message>); 3]| {
            let lists = lists.into_iter();
            let lists = lists.flat_map(|(key, list)| [self.caption(key).into(), list]);
            lists.collect::<Vec<_>>()
        };
        let looks = self.looks.lists(l, self.kept.logo, Message::Logo);
        let (appearances, now) = (&self.appearances, self.kept.appearance);
        let appearance = appearances.lists(l, now, Message::Appearance);
        let sign_out = button(text(l.tr(Key::SignOut)))
            .style(ButtonStyle::Secondary)
            .on_press(Message::SignOut)
            .padding(Padding::symmetric(space::SM, space::MD));
        let mut account = vec![
            text(self.signed_in_as(&conversation.account))
                .color(self.theme.text_muted)
                .into(),
        ];
        account.extend(conversation.account_buttons(l));
        account.push(Element::from(sign_out).key("sign-out"));
        let parts = calls.into_iter().chain([
            part(Key::SettingsGeneral, general),
            part(Key::SettingsAppearance, captioned(appearance)),
            part(Key::SettingsLogo, captioned(looks)),
            part(Key::SettingsAccount, account),
        ]);
        let parts = wrap(parts).spacing(space::XL);
        parts.align_items(Alignment::Start).into()
    }

    /// The call that the user is in. It is there on each screen: their microphone may be on.
    fn own_call<'a>(&'a self, conversation: &'a Conversation) -> Option<Element<'a, Message>> {
        let call = conversation.own_call(&self.l10n, self.theme)?;
        Some(call.key("call"))
    }

    fn leaving<'a>(&'a self, conversation: &'a Conversation) -> Element<'a, Message> {
        let l = &self.l10n;
        let act = |key, style, message| {
            button(text(l.tr(key)))
                .style(style)
                .on_press(message)
                .padding(space::MD)
        };
        let buttons = row([
            act(Key::Cancel, ButtonStyle::Secondary, Message::Stay)
                .focus(0)
                .catch_focus(true)
                .into(),
            act(Key::SignOutAnyway, ButtonStyle::Danger, Message::SignOut).into(),
        ])
        .spacing(space::SM);
        let lost = self.would_be_lost(conversation).into_iter();
        column(
            lost.map(|lost| text(lost).into())
                .chain([Element::from(buttons).key("buttons")]),
        )
        .spacing(space::LG)
        .align_items(Alignment::Center)
        .into()
    }

    /// A screen in the middle of the window, which scrolls if the window is too small.
    fn middle<'a>(&'a self, head: Head, content: Element<'a, Message>) -> Element<'a, Message> {
        let l = &self.l10n;
        let (heading, logo) = match head {
            Head::Welcome => (Key::WelcomeHeading, 96.0),
            Head::Form => (Key::WelcomeHeading, 56.0),
            Head::Says(key) => (key, 96.0),
        };
        let tagline = matches!(head, Head::Welcome)
            .then(|| text(l.tr(Key::AppTagline)).size(type_scale::TITLE).into());
        let languages = container(self.languages()).max_width(SIDEBAR_WIDTH);
        let logo = logo::logo(self.kept.logo, self.theme, logo).moves(true);
        let heading = text(l.tr(heading))
            .size(type_scale::DISPLAY)
            .heading(1)
            .weight(Weight::Semibold);
        let is_form = matches!(head, Head::Form);
        let content = column(
            [
                Element::from(logo).key("logo"),
                Element::from(heading).key("heading"),
            ]
            .into_iter()
            .chain(tagline)
            .chain([
                content.key("content"),
                Element::from(languages).key("languages"),
            ]),
        )
        .spacing(if is_form { space::MD } else { space::LG })
        .padding(if is_form { space::MD } else { space::XL })
        .width(Length::Fill)
        .align_items(Alignment::Center);
        let color = self.kept.logo.tint.color(self.theme.dark);
        let typed = match &self.screen {
            Screen::SignIn(form) => form.typed(),
            _ => 0,
        };
        scrollable(ears::ears(content, color, typed))
            .fills(true)
            .into()
    }

    fn already_open(&self) -> Element<'_, Message> {
        let l = &self.l10n;
        column([
            text(l.tr(Key::AlreadyOpenHeading))
                .size(type_scale::TITLE)
                .heading(2)
                .weight(Weight::Semibold)
                .into(),
            text(l.tr(Key::AlreadyOpenBody)).into(),
            button(text(l.tr(Key::CloseWindow)))
                .on_press(Message::Close)
                .padding(space::MD)
                .into(),
        ])
        .spacing(space::LG)
        .align_items(Alignment::Center)
        .into()
    }
}

impl toolkit::App for App {
    type Message = Message;

    fn started(&mut self, cx: &mut AppCx<'_, Message>) {
        self.commands = self.connect.take().and_then(|connect| connect(cx.sender()));
        self.ask(Command::Resume, cx);
    }

    fn update(&mut self, message: Message, cx: &mut AppCx<'_, Message>) {
        match message {
            Message::Language(locale) => {
                // Rebuilding the localizer is the whole language switch: every view reads from
                // it. Text shaping and the title bar are the toolkit's.
                self.l10n = Localizer::new(locale);
                self.ways = ways(&self.l10n);
                self.looks = logo::Looks::all(&self.l10n);
                self.appearances = Appearances::all(&self.l10n);
                self.loudness = Loudness::all(&self.l10n);
                self.list_devices();
                self.list_talks();
                self.kept.language = Some(locale);
                self.keep();
                if let Some(command) = self.use_talk() {
                    self.ask(command, cx);
                }
                cx.set_language(locale.tag());
                cx.set_title(self.l10n.tr(Key::AppName));
                self.say_anew(cx);
            }
            Message::ColorScheme(scheme) => {
                self.scheme = scheme;
                self.theme = self.kept.appearance.theme(scheme);
            }
            Message::Appearance(appearance) => {
                self.kept.appearance = appearance;
                self.theme = appearance.theme(self.scheme);
                self.keep();
            }
            Message::Notices(shown) => {
                self.kept.notices = shown;
                self.keep();
                self.say_anew(cx);
            }
            Message::Logo(look) => {
                self.kept.logo = look;
                self.keep();
            }
            Message::Focused(is_focused) => {
                if self.notices.focus(is_focused) {
                    self.notify(true, Change::Message, cx);
                }
                // Maybe they come back because they have connected another device.
                if is_focused && matches!(&self.screen, Screen::Conversation(it) if it.has_calls())
                {
                    self.ask(Command::LookForDevices, cx);
                }
            }
            Message::Microphone(microphone) => {
                let speakers = self.kept.devices.speakers.clone();
                let devices = Config {
                    microphone,
                    speakers,
                };
                self.choose_devices(devices, cx);
            }
            Message::Speakers(speakers) => {
                let microphone = self.kept.devices.microphone.clone();
                let devices = Config {
                    microphone,
                    speakers,
                };
                self.choose_devices(devices, cx);
            }
            Message::Talk(talk) => {
                self.kept.talk = talk;
                self.keep();
                self.list_talks();
                let command = self.use_talk();
                if let Screen::Conversation(conversation) = &mut self.screen {
                    for alert in conversation.take_alerts(&self.l10n) {
                        cx.announce(alert);
                    }
                }
                if let Some(command) = command {
                    self.ask(command, cx);
                }
            }
            Message::NoticeChosen => self.follow_notice(cx),
            Message::Conversation(message) => self.converse(message, cx),
            Message::SignIn(message) => self.sign_in(message, cx),
            Message::SignOut => self.sign_out(cx),
            Message::Stay => {
                self.screen = match std::mem::replace(&mut self.screen, Screen::Opening) {
                    Screen::Leaving(mut conversation) => {
                        conversation.stay();
                        conversation.send_keys_back();
                        Screen::Conversation(conversation)
                    }
                    other => other,
                };
            }
            Message::Close => cx.exit(),
            Message::Backend(event) => self.hear(event, cx),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        match &self.screen {
            Screen::Opening => self.middle(Head::Welcome, text(self.l10n.tr(Key::Opening)).into()),
            Screen::SigningOut => self.middle(Head::Says(Key::SigningOut), column([]).into()),
            Screen::AlreadyOpen => self.middle(Head::Welcome, self.already_open()),
            Screen::SignIn(form) => self.middle(Head::Form, form.view(&self.l10n, &self.theme)),
            Screen::Leaving(conversation) => {
                let question = self.middle(Head::Says(Key::SignOut), self.leaving(conversation));
                let question = question.key("question");
                let own_call = self.own_call(conversation).into_iter();
                let own_call = own_call.flat_map(|call| [horizontal_rule().into(), call]);
                column([question].into_iter().chain(own_call)).into()
            }
            Screen::Conversation(conversation) => row([
                self.sidebar(conversation),
                vertical_rule().into(),
                if conversation.has_settings() {
                    conversation.settings(&self.l10n, self.theme, self.choices(conversation))
                } else {
                    conversation.view(&self.l10n, &self.theme)
                },
            ])
            .height(Length::Fill)
            .into(),
        }
    }

    fn theme(&self) -> Theme {
        self.theme
    }

    fn may_move(&self) -> bool {
        self.kept.appearance.moves
    }

    fn color_scheme_changed(&self, scheme: Option<ColorScheme>) -> Option<Message> {
        Some(Message::ColorScheme(scheme))
    }

    fn focus_changed(&self, is_focused: bool) -> Option<Message> {
        Some(Message::Focused(is_focused))
    }

    fn notice_chosen(&self) -> Option<Message> {
        Some(Message::NoticeChosen)
    }

    fn takes_files(&self) -> Option<fn(Vec<PathBuf>) -> Message> {
        let Screen::Conversation(conversation) = &self.screen else {
            return None;
        };
        let dropped = |paths| Message::Conversation(conversation::Message::Dropped(Private(paths)));
        conversation.takes_files().then_some(dropped)
    }

    fn frame_shown(&self) {
        if let Some(probe) = &self.probe {
            probe.first_present();
            if matches!(&self.screen, Screen::Conversation(it) if it.has_written()) {
                probe.interactive();
            }
        }
        let conversation = match &self.screen {
            Screen::Conversation(conversation) => conversation,
            Screen::Leaving(conversation) => {
                // It has no view of its own that shows any.
                conversation.begin_pictures();
                conversation
            }
            _ => return,
        };
        if let Some(commands) = &self.commands
            && let Some(command) = conversation.frame_shown()
        {
            commands(command);
        }
    }
}

#[cfg(test)]
mod tests;
