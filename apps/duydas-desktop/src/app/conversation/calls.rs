//! Calls: who is in one, and the user's own place in it (ADR 0117).

use std::collections::HashMap;
use std::fmt;
use std::mem;

use duydas_client::calls::held::Why as NoKey;
use duydas_client::calls::{News, State, Talk, Why};
use duydas_client::voice::Config;
use duydas_core::permissions::Permissions;
use duydas_i18n::{Key, Localizer, args};
use duydas_proto::v1::{CallMember, ErrorCode};
use duydas_toolkit::widgets::{Button, ButtonStyle, Space, button, column, pick_list, row, text};
use duydas_toolkit::{Alignment, Element, Length, Padding, Theme, Weight};
use duydas_ui::tokens::{space, text as type_scale};

use super::super::Message as AppMessage;
use super::{Alert, BESIDE_TITLE, Conversation, Message, Status, one_line};
use crate::app::{icons, initial};
use crate::backend::Command;
use crate::settings::Volumes;

/// How much of a channel's name is shown with the call, in UTF-16 units.
const LONGEST_NAME: usize = 40;

/// What the conversation knows of calls.
#[derive(Default)]
pub(super) struct Calls {
    /// So many can be in one. 0 if the server has none.
    most: u32,
    /// The user's number.
    user_id: u64,
    /// Who is in the call of each channel that has one.
    members: HashMap<u64, Vec<CallMember>>,
    own: Option<Own>,
    is_muted: bool,
    /// Those that the user chose.
    devices: Config,
    /// When the others hear the user, and the name of the key for it in their language, if this knows it.
    talk: Talk,
    key: Option<String>,
    /// Counts the calls that the user went into. The keys go to one of the call's buttons each time,
    /// unless the user has gone on to something else.
    visits: u64,
    takes_keys: bool,
    /// How loud the user hears the others, and what the call was told of that last.
    volumes: Volumes,
    told_volumes: Vec<(u32, f32)>,
    /// Whose volume can be chosen now.
    shows_volume: Option<u64>,
    /// Whose was closed last with a press. The keys stay at that name, also if a screen reader pressed.
    closed_volume: Option<u64>,
    /// Counts how often one was opened or closed. The keys go along each time.
    volume_visits: u64,
}

/// How loud someone is heard, in percent, and that in the user's language.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Loudness(u16, String);

impl Loudness {
    /// What there is to choose from.
    pub(crate) fn all(l: &Localizer) -> Vec<Self> {
        let said = |percent| Self(percent, Self::say(l, percent));
        Volumes::STEPS.map(said).into()
    }

    fn say(l: &Localizer, percent: u16) -> String {
        match percent {
            0 => l.tr(Key::CallVolumeNone),
            _ => l.tr_args(
                Key::CallVolumePercent,
                &args!(percent = l.format_integer(percent.into())),
            ),
        }
    }
}

impl fmt::Display for Loudness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

/// The call that the user is in, wants to be in, or was in until something ended it.
struct Own {
    channel_id: u64,
    /// It is not in the list any more once the user is taken out of it.
    channel: String,
    stage: Stage,
    /// The sources that speak.
    speaking: Vec<u32>,
    microphone_works: bool,
    speakers_work: bool,
    /// What is in the way of the key to talk.
    no_key: Option<NoKey>,
    /// The key is held.
    talks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Joining,
    In,
    Over(Why),
}

/// What a screen reader is told of calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Told {
    /// Where the user is by now, and how it is there.
    Own,
    Left,
    /// The user can only listen from now on.
    Listens,
    /// The others can hear them again.
    Speaks,
    /// Which devices work again.
    Works {
        microphone: bool,
        speakers: bool,
    },
    Muted(bool),
    /// When the others hear them.
    Talk,
    Came(String),
    Went(String),
}

fn why(why: Why) -> Key {
    match why {
        Why::Refused(code) => match code {
            ErrorCode::NOT_ALLOWED => Key::CallErrorNotAllowed,
            ErrorCode::TOO_MANY => Key::CallErrorFull,
            ErrorCode::RATE_LIMITED => Key::CallErrorTooFast,
            ErrorCode::CALL_ELSEWHERE => Key::CallErrorElsewhere,
            ErrorCode::CALL_NO_VOICE => Key::CallErrorNoVoice,
            _ => Key::CallErrorOther,
        },
        Why::Microphone => Key::CallErrorMicrophone,
        Why::Speakers => Key::CallErrorSpeakers,
        Why::NoWay => Key::CallErrorNoWay,
        Why::Offline => Key::CallErrorOffline,
        _ => Key::CallErrorOther,
    }
}

fn why_no_key(why: NoKey) -> Key {
    match why {
        NoKey::NoKey => Key::CallKeyNone,
        NoKey::Taken => Key::CallKeyTaken,
        _ => Key::CallKeyUnsupported,
    }
}

impl Own {
    /// With the channel's name as `channel` has it.
    fn say(&self, l: &Localizer, channel: &str) -> String {
        let key = match self.stage {
            Stage::Joining => Key::CallJoining,
            Stage::In => Key::CallIn,
            Stage::Over(reason) => return l.tr(why(reason)),
        };
        l.tr_args(key, &args!(channel = channel))
    }

    /// What does not work, although the user is in the call.
    fn broken(&self, l: &Localizer) -> Vec<String> {
        let mut broken = Vec::new();
        if self.stage == Stage::In && !self.microphone_works {
            broken.push(l.tr(Key::CallMicrophoneBroken));
        }
        if self.stage == Stage::In && !self.speakers_work {
            broken.push(l.tr(Key::CallSpeakersBroken));
        }
        if self.stage == Stage::In
            && let Some(why) = self.no_key
        {
            broken.push(l.tr(why_no_key(why)));
        }
        broken
    }
}

impl Conversation {
    /// The server is there anew. It tells of the calls that there are.
    pub(super) fn has_calls_for(&mut self, most: u32, user_id: u64) -> Option<Command> {
        (self.calls.most, self.calls.user_id) = (most, user_id);
        self.calls.members.clear();
        self.has_calls().then_some(Command::LookForDevices)
    }

    /// Without a connection nobody knows who is in a call.
    pub(super) fn forget_calls(&mut self) {
        self.calls.members.clear();
        self.settle_volume();
    }

    /// The user is not in this channel any more. The server does not say who is in its call now, nor
    /// that nobody is if they come back.
    pub(super) fn forget_call(&mut self, channel_id: u64) {
        self.calls.members.remove(&channel_id);
        self.settle_volume();
    }

    /// The user has gone on to something else, which the keys stay with.
    pub(crate) fn settle_call_keys(&mut self) {
        self.calls.takes_keys = false;
    }

    pub(crate) fn has_calls(&self) -> bool {
        self.calls.most > 0
    }

    /// The user's call goes on with these, if they are in one or on the way there.
    pub(crate) fn use_devices(&mut self, devices: Config) -> Option<Command> {
        if self.calls.devices == devices {
            return None;
        }
        self.calls.devices = devices;
        let own = self.calls.own.as_ref()?;
        match own.stage {
            Stage::Joining | Stage::In => self.join_call(own.channel_id),
            Stage::Over(_) => None,
        }
    }

    /// The others hear the user like this from now on. `name` is what the user calls the key for it.
    pub(crate) fn use_talk(&mut self, talk: Talk, name: Option<String>) -> Option<Command> {
        let key = |talk: &Talk| match talk {
            Talk::Open => None,
            Talk::Held { key, .. } => Some(*key),
        };
        let is_other = self.calls.talk != talk;
        let is_other_key = key(&self.calls.talk) != key(&talk);
        // What the system calls it is not known here, and stays.
        if is_other_key || name.is_some() {
            self.calls.key = name;
        }
        self.calls.talk = talk.clone();
        // Also after a call that is over: they may be on the way into another, and that news be late.
        let own = self.calls.own.as_mut().filter(|_| is_other)?;
        if is_other_key {
            (own.no_key, own.talks) = (None, false);
            if own.stage == Stage::In && !self.calls.is_muted {
                self.alerts.push(Alert::Call(Told::Talk));
            }
        }
        Some(Command::Talk(talk))
    }

    /// How loud the user hears the others from now on. Nobody is in a call yet.
    pub(crate) fn use_volumes(&mut self, volumes: Volumes) {
        self.calls.volumes = volumes;
    }

    pub(crate) fn volumes(&self) -> &Volumes {
        &self.calls.volumes
    }

    pub(super) fn show_volume(&mut self, user_id: u64) {
        let before = self.calls.shows_volume.take();
        let closes = before == Some(user_id);
        self.calls.shows_volume = (!closes).then_some(user_id);
        self.calls.closed_volume = closes.then_some(user_id);
        self.calls.volume_visits += 1;
    }

    pub(super) fn set_volume(&mut self, user_id: u64, percent: u16) -> Option<Command> {
        self.calls.volumes.set(user_id, percent);
        self.tell_volumes()
    }

    /// The user is in the call of this channel or on the way into it.
    pub(super) fn is_calling_in(&self, channel_id: u64) -> bool {
        let own = self.calls.own.as_ref();
        own.is_some_and(|own| own.channel_id == channel_id && !matches!(own.stage, Stage::Over(_)))
    }

    /// A list whose person went away does not open by itself when they come back.
    fn settle_volume(&mut self) {
        let own = self.calls.own.as_ref().filter(|own| own.stage == Stage::In);
        let there = own.and_then(|own| self.calls.members.get(&own.channel_id));
        let is_there = |id: &u64| there.is_some_and(|all| all.iter().any(|it| it.user_id == *id));
        let shows = self.calls.shows_volume.filter(is_there);
        let closed = self.calls.closed_volume.filter(is_there);
        (self.calls.shows_volume, self.calls.closed_volume) = (shows, closed);
    }

    /// What the call has to know, if that has changed. No two voices on a server have the same source, so
    /// it can know those of all channels.
    fn tell_volumes(&mut self) -> Option<Command> {
        let calls = &mut self.calls;
        let mut volumes: Vec<_> = (calls.members.values().flatten())
            .map(|member| (member.ssrc, calls.volumes.of(member.user_id)))
            .filter(|(_, percent)| *percent != Volumes::AS_IT_COMES)
            .map(|(ssrc, percent)| (ssrc, f32::from(percent) / 100.0))
            .collect();
        volumes.sort_by_key(|(ssrc, _)| *ssrc);
        let is_news = volumes != calls.told_volumes;
        calls.told_volumes.clone_from(&volumes);
        is_news.then_some(Command::Volumes(volumes))
    }

    pub(super) fn join_call(&mut self, channel_id: u64) -> Option<Command> {
        let channel = self.channel_name(channel_id)?.to_owned();
        self.calls.own = Some(Own {
            channel_id,
            channel,
            stage: Stage::Joining,
            speaking: Vec::new(),
            microphone_works: true,
            speakers_work: true,
            no_key: None,
            talks: false,
        });
        self.alerts.push(Alert::Call(Told::Own));
        let (devices, talk) = (self.calls.devices.clone(), self.calls.talk.clone());
        Some(Command::JoinCall(channel_id, devices, talk))
    }

    /// The user presses the button at the channel, which goes away.
    pub(super) fn go_into_call(&mut self, channel_id: u64) -> Option<Command> {
        let command = self.join_call(channel_id)?;
        self.calls.visits += 1;
        self.calls.takes_keys = true;
        self.pages.keep_keys();
        Some(command)
    }

    /// The user leaves the call, or has read why it is over.
    pub(super) fn leave_call(&mut self) -> Option<Command> {
        let own = self.calls.own.take()?;
        // The button that has the keys goes away.
        self.send_keys_back();
        if !matches!(own.stage, Stage::Over(_)) {
            self.alerts.push(Alert::Call(Told::Left));
        }
        // Also if it is over: that may be late news, and the user on the way into another one.
        Some(Command::LeaveCall)
    }

    pub(super) fn mute(&mut self) -> Command {
        self.calls.is_muted = !self.calls.is_muted;
        let is_muted = self.calls.is_muted;
        self.alerts.push(Alert::Call(Told::Muted(is_muted)));
        Command::Mute(is_muted)
    }

    pub(super) fn hear_call(&mut self, news: News) -> Option<Command> {
        match news {
            News::State(state) => {
                self.hear_own(state);
                self.settle_volume();
            }
            News::Speaking(sources) => {
                if let Some(own) = &mut self.calls.own {
                    own.speaking = sources;
                }
            }
            News::Devices {
                microphone,
                speakers,
            } => {
                let own = self.calls.own.as_mut()?;
                let is_news = (own.microphone_works, own.speakers_work) != (microphone, speakers);
                let works = Told::Works {
                    microphone: microphone && !own.microphone_works,
                    speakers: speakers && !own.speakers_work,
                };
                (own.microphone_works, own.speakers_work) = (microphone, speakers);
                if is_news && own.stage == Stage::In {
                    let none = Told::Works {
                        microphone: false,
                        speakers: false,
                    };
                    let told = if works == none { Told::Own } else { works };
                    self.alerts.push(Alert::Call(told));
                }
                return is_news.then_some(Command::LookForDevices);
            }
            News::Key(name) => {
                // Otherwise it is that of the settings.
                let is_other = name.is_some_and(|name| {
                    let name = Some(name).filter(|name| !name.is_empty());
                    let before = mem::replace(&mut self.calls.key, name);
                    before != self.calls.key
                });
                let own = self.calls.own.as_mut()?;
                own.no_key = None;
                // A desktop may ask the user only once they are there.
                let needs_key = self.calls.talk != Talk::Open && !self.calls.is_muted;
                if is_other && needs_key && own.stage == Stage::In {
                    self.alerts.push(Alert::Call(Told::Talk));
                }
            }
            News::NoKey(why) => {
                // It may come late, and the user need no key any more.
                let needs_key = self.calls.talk != Talk::Open;
                let own = self.calls.own.as_mut().filter(|_| needs_key)?;
                own.no_key = Some(why);
                // Otherwise it is said once they are there, and not muted.
                if own.stage == Stage::In && !self.calls.is_muted {
                    self.alerts.push(Alert::Call(Told::Talk));
                }
            }
            News::Talks(talks) => {
                if let Some(own) = &mut self.calls.own {
                    own.talks = talks;
                }
            }
        }
        None
    }

    fn hear_own(&mut self, state: State) {
        let (channel_id, stage) = match state {
            State::Joining { channel_id } => (channel_id, Stage::Joining),
            State::In { channel_id } => (channel_id, Stage::In),
            State::Out { why: Some(why) } => {
                // Otherwise they have left meanwhile, and need not know.
                if let Some(own) = &mut self.calls.own {
                    own.stage = Stage::Over(why);
                    own.speaking.clear();
                    self.alerts.push(Alert::Call(Told::Own));
                }
                return;
            }
            // The user left, and this knows it already.
            State::Out { why: None } => return,
        };
        // What was still on its way when the user went elsewhere, or left.
        if let Some(own) = &mut self.calls.own
            && own.channel_id == channel_id
            && own.stage != stage
        {
            // The end was that of the call before, which the user has just joined anew or gone on from.
            // The button that had the keys was away meanwhile.
            if matches!(own.stage, Stage::Over(_)) && self.calls.takes_keys {
                self.calls.visits += 1;
            }
            own.stage = stage;
            own.speaking.clear();
            (own.microphone_works, own.speakers_work) = (true, true);
            self.alerts.push(Alert::Call(Told::Own));
        }
    }

    pub(super) fn hear_members(
        &mut self,
        channel_id: u64,
        members: Vec<CallMember>,
    ) -> Option<Command> {
        let me = self.calls.user_id;
        let listened = self.listens_only();
        let before = self.calls.members.remove(&channel_id).unwrap_or_default();
        let is_in = |all: &[CallMember], id| all.iter().any(|member| member.user_id == id);
        // They may be there with another device.
        let is_here = (self.calls.own.as_ref())
            .is_some_and(|own| own.channel_id == channel_id && own.stage == Stage::In);
        // Those who were there before the user came are in the list.
        if is_here && is_in(&before, me) && is_in(&members, me) {
            let came = members.iter().filter(|it| !is_in(&before, it.user_id));
            let went = before.iter().filter(|it| !is_in(&members, it.user_id));
            let came = came.map(|it| Told::Came(it.name.clone()));
            let told = came.chain(went.map(|it| Told::Went(it.name.clone())));
            self.alerts.extend(told.map(Alert::Call));
        }
        if !members.is_empty() {
            self.calls.members.insert(channel_id, members);
        }
        if !listened && self.listens_only() {
            self.alerts.push(Alert::Call(Told::Listens));
        }
        // Not if they are not in the list any more.
        let is_still_in = (self.calls.members.get(&channel_id)).is_some_and(|all| is_in(all, me));
        if listened && is_here && is_still_in && !self.listens_only() {
            self.alerts.push(Alert::Call(Told::Speaks));
        }
        self.settle_volume();
        self.tell_volumes()
    }

    pub(super) fn say_call(&self, l: &Localizer, told: Told) -> String {
        match told {
            Told::Own => {
                let own = self.calls.own.as_ref();
                let said = own.map(|own| {
                    let mut said = vec![own.say(l, &own.channel)];
                    let is_over = matches!(own.stage, Stage::Over(_));
                    said.extend((self.calls.is_muted && !is_over).then(|| l.tr(Key::CallMutedNow)));
                    said.extend(self.how_to_talk(l));
                    said.extend(own.broken(l));
                    said.extend(self.listens_only().then(|| l.tr(Key::CallListenOnly)));
                    said.join(" ")
                });
                said.unwrap_or_default()
            }
            Told::Left => l.tr(Key::CallLeft),
            Told::Listens => l.tr(Key::CallListenOnly),
            Told::Speaks => [l.tr(Key::CallMaySpeak), self.say_microphone(l)].join(" "),
            Told::Works {
                microphone,
                speakers,
            } => {
                let works = match (microphone, speakers) {
                    (true, true) => Key::CallDevicesWork,
                    (true, false) => Key::CallMicrophoneWorks,
                    (false, _) => Key::CallSpeakersWork,
                };
                let broken = self.calls.own.as_ref().map(|own| own.broken(l));
                let mut said = vec![l.tr(works)];
                said.extend(broken.unwrap_or_default());
                said.join(" ")
            }
            Told::Muted(_) | Told::Talk => self.say_microphone(l),
            Told::Came(name) => l.tr_args(Key::CallCame, &args!(name = name.as_str())),
            Told::Went(name) => l.tr_args(Key::CallWent, &args!(name = name.as_str())),
        }
    }

    /// Whether it is on, and if so, what keeps the others from hearing the user nevertheless.
    fn say_microphone(&self, l: &Localizer) -> String {
        if self.calls.is_muted {
            return l.tr(Key::CallMutedNow);
        }
        let own = self.calls.own.as_ref();
        let own = own.filter(|own| own.stage == Stage::In);
        let is_broken = own.is_some_and(|own| !own.microphone_works);
        let no_key = own.and_then(|own| own.no_key);
        let how = match (&self.calls.talk, no_key) {
            (Talk::Open, _) => l.tr(Key::CallHeardNow),
            (Talk::Held { .. }, None) => self.say_key(l),
            (Talk::Held { .. }, Some(why)) => l.tr(why_no_key(why)),
        };
        let but = [
            (self.listens_only(), Key::CallListenOnly),
            (is_broken, Key::CallMicrophoneBroken),
        ];
        let but = but.into_iter().filter(|(is_so, _)| *is_so);
        let said = [how].into_iter().chain(but.map(|it| l.tr(it.1)));
        said.collect::<Vec<_>>().join(" ")
    }

    fn say_key(&self, l: &Localizer) -> String {
        match &self.calls.key {
            Some(key) => l.tr_args(Key::CallHoldKey, &args!(key = key.as_str())),
            None => l.tr(Key::CallHoldSystemKey),
        }
    }

    /// Which key to hold, if that is what keeps the others from hearing the user.
    fn how_to_talk(&self, l: &Localizer) -> Option<String> {
        let own = self.calls.own.as_ref()?;
        let is_so = own.stage == Stage::In
            && own.no_key.is_none()
            && own.microphone_works
            && !self.calls.is_muted
            && !self.listens_only()
            && self.calls.talk != Talk::Open;
        is_so.then(|| self.say_key(l))
    }

    /// Whether the user is in a call where the server does not let the others hear them.
    fn listens_only(&self) -> bool {
        let own = self.calls.own.as_ref();
        let own = own.filter(|own| own.stage == Stage::In);
        let members = own.and_then(|own| self.calls.members.get(&own.channel_id));
        members.is_some_and(|members| {
            let me = |it: &&CallMember| it.user_id == self.calls.user_id;
            members.iter().find(me).is_some_and(|it| !it.may_speak)
        })
    }

    /// The button beside the title of the channel that is shown.
    pub(super) fn call_button(&self, l: &Localizer) -> Option<Element<'static, AppMessage>> {
        let channel_id = self.shown?;
        let own = self.calls.own.as_ref();
        let is_there = own
            .is_some_and(|it| it.channel_id == channel_id && !matches!(it.stage, Stage::Over(_)));
        let can = self.has_calls()
            && self.status == Status::Online
            && self.pages.may(Permissions::CONNECT);
        (can && !is_there).then(|| {
            let join = icons::with_text(&icons::JOIN_CALL, l.tr(Key::CallJoin), Length::Shrink);
            // At least as high as the others, and higher where its text takes two lines.
            let least = Space::new(0.0, BESIDE_TITLE - 2.0 * space::SM);
            let join = row([least.into(), join]).align_items(Alignment::Center);
            let join = acting(button(join), Message::JoinCall(channel_id));
            let join = join.padding(Padding::symmetric(space::SM, space::MD));
            Element::from(join).key("join-call")
        })
    }

    /// Below the name of a channel: who is in its call.
    pub(super) fn members_of<'a>(
        &'a self,
        l: &Localizer,
        theme: Theme,
        channel_id: u64,
        loudness: &'a [Loudness],
    ) -> Option<Element<'a, AppMessage>> {
        let members = self.calls.members.get(&channel_id)?;
        let own = self.calls.own.as_ref();
        let own = own.filter(|own| own.channel_id == channel_id && own.stage == Stage::In);
        let members = members.iter().map(|member| {
            let is_silent = member.muted || !member.may_speak;
            let speaks = !is_silent && own.is_some_and(|own| own.speaking.contains(&member.ssrc));
            let name_of = args!(name = member.name.as_str());
            let said = if is_silent {
                l.tr_args(Key::CallMuted, &name_of)
            } else if speaks {
                l.tr_args(Key::CallSpeaking, &name_of)
            } else {
                member.name.clone()
            };
            let volume = self.calls.volumes.of(member.user_id);
            let with_volume = |said: String| {
                if volume == Volumes::AS_IT_COMES {
                    return said;
                }
                let volume = Loudness::say(l, volume);
                l.tr_args(
                    Key::CallMemberVolume,
                    &args!(member = said, volume = volume),
                )
            };
            // A screen reader may read a name that has the keys each time it changes. Who speaks is
            // heard anyway.
            let heard = if speaks {
                member.name.clone()
            } else {
                said.clone()
            };
            let (said, heard) = (with_volume(said), with_volume(heard));
            let color = if speaks { theme.text } else { theme.text_muted };
            let said = text(said).size(type_scale::CAPTION).color(color);
            let said = said.width(Length::Fill);
            let disc = initial::initial(l, theme, &member.name, initial::SMALL, speaks);
            let said = row([disc, said.into()])
                .spacing(space::SM)
                .align_items(Alignment::Center);
            // Nobody else is heard, and the user does not hear themselves. The names stay where they are
            // when that changes, and in line with each other.
            if own.is_none() || member.user_id == self.calls.user_id {
                let said = column([said.into()]).padding(space::XS);
                return Element::from(said.width(Length::Fill)).key(member.user_id);
            }
            let user_id = member.user_id;
            let name = button(said)
                .style(ButtonStyle::Text)
                .label(l.tr_args(Key::CallVolumeChange, &args!(member = heard)))
                .on_press(AppMessage::Conversation(Message::ShowVolume(user_id)))
                .padding(space::XS)
                .width(Length::Fill);
            let name = if self.calls.closed_volume == Some(user_id) {
                name.focus(self.calls.volume_visits)
            } else {
                name
            };
            let list = (self.calls.shows_volume == Some(user_id)).then(|| {
                let chosen = loudness.iter().find(|it| it.0 == volume).cloned();
                let choose =
                    move |it: Loudness| AppMessage::Conversation(Message::Volume(user_id, it.0));
                let list = pick_list(loudness, chosen, choose)
                    .label(l.tr_args(Key::CallVolumeOf, &name_of))
                    .focus(self.calls.volume_visits)
                    .width(Length::Fill);
                Element::from(list).key("volume")
            });
            let all = [Element::from(name).key("name")].into_iter().chain(list);
            let all = column(all).spacing(space::XS).width(Length::Fill);
            Element::from(all).key(user_id)
        });
        let members = column(members).spacing(space::XS).padding(Padding {
            left: space::LG,
            ..Padding::ZERO
        });
        Some(members.width(Length::Fill).into())
    }

    /// Below the channels, whatever else is shown: the call that the user is in.
    pub(crate) fn own_call(&self, l: &Localizer, theme: Theme) -> Option<Element<'_, AppMessage>> {
        let own = self.calls.own.as_ref()?;
        let is_over = matches!(own.stage, Stage::Over(_));
        // A long name would leave no room for the channels.
        let said = text(own.say(l, &one_line(&own.channel, LONGEST_NAME))).weight(Weight::Semibold);
        let said = said.color(if is_over { theme.danger } else { theme.text });
        let mut parts = vec![Element::from(said).key("where")];
        let broken = own.broken(l).into_iter();
        parts.extend(broken.map(|broken| text(broken).color(theme.danger).into()));
        if let Some(how) = self.how_to_talk(l) {
            let (said, color) = if own.talks {
                (l.tr(Key::CallTalking), theme.text)
            } else {
                (how, theme.text_muted)
            };
            let said = text(said).color(color).size(type_scale::CAPTION);
            parts.push(Element::from(said).key("talk"));
        }
        if self.listens_only() {
            let only = text(l.tr(Key::CallListenOnly)).color(theme.text_muted);
            parts.push(only.size(type_scale::CAPTION).into());
        }
        let again = |key| act(l.tr(key), Message::JoinCall(own.channel_id));
        let works = own.microphone_works && own.speakers_work && own.no_key.is_none();
        if own.stage == Stage::In && !works {
            parts.push(Element::from(again(Key::CallReconnect)).key("reconnect"));
        }
        // The call may end just as the user presses a button in the last line. So none that opens the
        // microphone comes there.
        if is_over {
            if self.is_in(own.channel_id) {
                parts.push(Element::from(again(Key::CallJoinAgain)).key("again"));
            }
            let close = act(l.tr(Key::CallClose), Message::LeaveCall).catch_focus(true);
            parts.push(Element::from(close).key("close"));
        } else {
            let is_muted = self.calls.is_muted;
            // The icon is how it is now, and the name what a press does.
            let (icon, mute) = if is_muted {
                (&icons::MICROPHONE_OFF, Key::CallUnmute)
            } else {
                (&icons::MICROPHONE, Key::CallMute)
            };
            // The user may press twice to join. That is not to open the microphone either.
            // What the call is stands above the buttons.
            let mute = icons::alone(icon, l.tr(mute)).tip_below();
            let mute = acting(mute, Message::Mute);
            let leave = icons::alone(&icons::LEAVE_CALL, l.tr(Key::CallLeave)).tip_below();
            let leave = acting(leave, Message::LeaveCall).style(ButtonStyle::Danger);
            let (mute, leave) = match (self.calls.takes_keys, is_muted) {
                (false, _) => (mute, leave),
                (true, false) => (mute.focus(self.calls.visits), leave),
                (true, true) => (mute, leave.focus(self.calls.visits)),
            };
            let buttons = row([
                Element::from(mute).key("mute"),
                Element::from(leave).key("leave"),
            ]);
            parts.push(Element::from(buttons.spacing(space::SM)).key("buttons"));
        }
        let parts = column(parts)
            .spacing(space::SM)
            .padding(Padding::symmetric(space::LG, space::XL))
            .width(Length::Fill);
        Some(parts.into())
    }
}

fn act(said: String, message: Message) -> Button<'static, AppMessage> {
    let button = acting(button(text(said)), message);
    button.padding(Padding::symmetric(space::SM, space::MD))
}

fn acting<'a>(button: Button<'a, AppMessage>, message: Message) -> Button<'a, AppMessage> {
    button
        .style(ButtonStyle::Secondary)
        .on_press(AppMessage::Conversation(message))
        .padding(space::SM)
}
