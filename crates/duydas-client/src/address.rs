//! Where a server is, as someone types it.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// A server's address: `chat.example.org`, or `https://chat.example.org:8443`.
///
/// Without a scheme it is `https`. `http` is only for a server on this machine, as the password
/// would cross the network for everyone to read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Address {
    secure: bool,
    /// In small letters, an IPv6 address without its brackets.
    name: String,
    port: u16,
}

/// Why this is not a server's address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddressError {
    /// There is nothing.
    Empty,
    /// It begins with something other than `https://` or `http://`.
    Scheme,
    /// Something follows the name and the port, such as a path, or a user stands before them.
    Extra,
    /// This is neither a host's name nor an IP address.
    Name,
    /// The name has letters beyond ASCII. It has to be written as DNS has it, with `xn--`.
    NotAscii,
    /// The port is not a number from 1 to 65535.
    Port,
    /// `http` for a server that is not on this machine.
    Insecure,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "there is no address",
            Self::Scheme => "an address begins with https:// or with the server's name",
            Self::Extra => "an address is only a name and maybe a port",
            Self::Name => "this is neither a host's name nor an IP address",
            Self::NotAscii => "the name has to be written as DNS has it, with xn--",
            Self::Port => "a port is a number from 1 to 65535",
            Self::Insecure => "http is only for a server on this machine",
        })
    }
}

impl std::error::Error for AddressError {}

impl Address {
    /// One without TLS, whoever it is for.
    #[cfg(test)]
    pub(crate) fn insecure(name: &str, port: u16) -> Self {
        Self {
            secure: false,
            name: name.to_owned(),
            port,
        }
    }

    /// Whether the connection has TLS.
    #[must_use]
    pub fn is_secure(&self) -> bool {
        self.secure
    }

    /// The host's name or IP address, without brackets.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The port, whether it was written or not.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// As HTTP's `Host` has it: with the port only if it is not the usual one.
    pub(crate) fn host(&self) -> String {
        let usual = if self.secure { 443 } else { 80 };
        let name = if self.name.contains(':') {
            format!("[{}]", self.name)
        } else {
            self.name.clone()
        };
        if self.port == usual {
            name
        } else {
            format!("{name}:{}", self.port)
        }
    }
}

impl fmt::Display for Address {
    /// So that it can be read again. The same address is always written the same way.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.secure { "https" } else { "http" };
        write!(f, "{scheme}://{}", self.host())
    }
}

impl FromStr for Address {
    type Err = AddressError;

    fn from_str(text: &str) -> Result<Self, AddressError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(AddressError::Empty);
        }
        let (secure, rest) = match text.split_once("://") {
            None => (true, text),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (true, rest),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (false, rest),
            Some(_) => return Err(AddressError::Scheme),
        };
        // As it is copied from a browser.
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains(['/', '\\', '?', '#', '@']) {
            return Err(AddressError::Extra);
        }
        let (name, port) = if let Some(rest) = rest.strip_prefix('[') {
            let (inside, after) = rest.split_once(']').ok_or(AddressError::Name)?;
            let address: Ipv6Addr = inside.parse().map_err(|_| AddressError::Name)?;
            let port = match after {
                "" => None,
                after => Some(after.strip_prefix(':').ok_or(AddressError::Name)?),
            };
            (address.to_string(), port)
        } else {
            let (name, port) = match rest.split_once(':') {
                None => (rest, None),
                // An IPv6 address without brackets: where the port begins is anyone's guess.
                Some((_, port)) if port.contains(':') => return Err(AddressError::Name),
                Some((name, port)) => (name, Some(port)),
            };
            (host_name(name)?, port)
        };
        let port = match port {
            None if secure => 443,
            None => 80,
            // `parse` would take a sign too.
            Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => match port.parse() {
                Ok(port) if port != 0 => port,
                _ => return Err(AddressError::Port),
            },
            Some(_) => return Err(AddressError::Port),
        };
        if !secure && !is_here(&name) {
            return Err(AddressError::Insecure);
        }
        Ok(Self { secure, name, port })
    }
}

/// A name of DNS or an IPv4 address, in small letters.
fn host_name(name: &str) -> Result<String, AddressError> {
    if !name.is_ascii() {
        return Err(AddressError::NotAscii);
    }
    let name = name.to_ascii_lowercase();
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if name.len() > 253 || !name.split('.').all(label) {
        return Err(AddressError::Name);
    }
    // Systems take `127.1` or `0x7f.1` for an address too, and not all for the same one.
    let last = name.rsplit('.').next().unwrap_or_default();
    let number = last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x");
    if number && name.parse::<Ipv4Addr>().is_err() {
        return Err(AddressError::Name);
    }
    Ok(name)
}

/// Whether this is a name for the machine itself. What it stands for is looked at again before
/// anything is sent.
fn is_here(name: &str) -> bool {
    name == "localhost"
        || name
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read_and_written() {
        for (typed, written) in [
            ("chat.example.org", "https://chat.example.org"),
            (" Chat.Example.org/ ", "https://chat.example.org"),
            ("HTTPS://chat.example.org:443", "https://chat.example.org"),
            ("chat.example.org:8443", "https://chat.example.org:8443"),
            ("xn--duyda-m1a.example", "https://xn--duyda-m1a.example"),
            ("192.0.2.7", "https://192.0.2.7"),
            ("[2001:DB8:0::1]:8443", "https://[2001:db8::1]:8443"),
            ("[2001:db8::1]", "https://[2001:db8::1]"),
            ("http://localhost:8080", "http://localhost:8080"),
            ("http://127.0.0.1", "http://127.0.0.1"),
            ("http://[::1]:80", "http://[::1]"),
        ] {
            let address: Address = typed.parse().expect(typed);
            assert_eq!(address.to_string(), written);
            assert_eq!(written.parse(), Ok(address), "{written}");
        }
    }

    #[test]
    fn what_is_no_address_is_refused() {
        use AddressError as E;
        let long = format!("{}.example", "a".repeat(64));
        let longer = ["a".repeat(63).as_str(); 4].join(".");
        for (typed, error) in [
            ("", E::Empty),
            ("  ", E::Empty),
            ("https://", E::Name),
            ("ftp://example.org", E::Scheme),
            ("wss://example.org", E::Scheme),
            ("example.org/chat", E::Extra),
            ("example.org//", E::Extra),
            ("example.org?a", E::Extra),
            ("example.org#a", E::Extra),
            ("someone@example.org", E::Extra),
            ("https://example.org\\@example.com", E::Extra),
            ("example..org", E::Name),
            ("example.org.", E::Name),
            (".example.org", E::Name),
            ("-example.org", E::Name),
            ("example-.org", E::Name),
            ("exa mple.org", E::Name),
            ("exa\r\nmple.org", E::Name),
            ("exam_ple.org", E::Name),
            (&long, E::Name),
            (&longer, E::Name),
            ("127.1", E::Name),
            ("0x7f.0x1", E::Name),
            ("192.0.2.256", E::Name),
            ("2001:db8::1", E::Name),
            ("[2001:db8::1", E::Name),
            ("[2001:db8::1]8443", E::Name),
            ("[fe80::1%1]", E::Name),
            ("[192.0.2.7]", E::Name),
            ("duydaş.example", E::NotAscii),
            ("example.org:", E::Port),
            ("example.org:0", E::Port),
            ("example.org:+80", E::Port),
            ("example.org:65536", E::Port),
            ("http://example.org", E::Insecure),
            ("http://192.0.2.7", E::Insecure),
            ("http://localhost.example.org", E::Insecure),
        ] {
            assert_eq!(typed.parse::<Address>(), Err(error), "{typed}");
        }
    }
}
