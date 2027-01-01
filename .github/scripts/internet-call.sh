#!/usr/bin/env bash
# Two people in two homes talk through a real server over made-up internet connections, and each
# says how much of the other they heard, and how late. Linux only, as root, in a container or on a
# machine that may be thrown away: it makes network namespaces, and starts a PostgreSQL of its own.
#
#   internet-call.sh FOLDER [SECONDS [LIMIT]]
#
# With LIMIT it fails unless there was voice nearly all the time and at the end of each call, and more
# than half of what is said is heard within so many ms, and some of the last of it.
#
# FOLDER has duydas-server and internet_call, built with
#   cargo build --release -p duydas-server
#   cargo build --release -p duydas-client --example internet_call
#
# Both homes have the same private addresses behind NAT, as most do:
#
#   a 192.168.1.2 - router 198.51.100.11 -+- the internet -- server 198.51.100.10
#   b 192.168.1.2 - router 198.51.100.12 -+
set -euo pipefail

programs="$(realpath "$1")"
seconds="${2:-60}"
limit="${3:-}"
work="$(mktemp -d)"
chmod 755 "$work"
pg="$(printf '%s\n' /usr/lib/postgresql/*/bin | tail -1)"
spaces="internet server router-a router-b a b"
# What was made here, as only that goes away again.
made=""
folders=""

end() {
  # shellcheck disable=SC2046
  kill $(jobs -p) 2> /dev/null || true
  wait 2> /dev/null || true
  su postgres -c "$pg/pg_ctl -D $work/db -m immediate stop" > /dev/null 2>&1 || true
  for space in $made; do ip netns del "$space" 2> /dev/null || true; done
  for folder in $folders; do rm -rf "$folder"; done
  rm -rf "$work"
}
trap end EXIT

on() { ip netns exec "$@"; }

for space in $spaces; do
  # It fails if there is one already.
  ip netns add "$space"
  made="$made $space"
  on "$space" ip link set lo up
done
on internet ip link add exchange type bridge
on internet ip link set exchange up
# plug NAME ADDRESS: a line from there to the internet.
plug() {
  ip link add "to-$1" netns internet type veth peer name wan netns "$1"
  on internet ip link set "to-$1" master exchange up
  on "$1" ip addr add "$2/24" dev wan
  on "$1" ip link set wan up
}
plug server 198.51.100.10
plug router-a 198.51.100.11
plug router-b 198.51.100.12
for home in a b; do
  ip link add lan netns "router-$home" type veth peer name lan netns "$home"
  on "router-$home" ip addr add 192.168.1.1/24 dev lan
  on "router-$home" ip link set lan up
  on "$home" ip addr add 192.168.1.2/24 dev lan
  on "$home" ip link set lan up
  on "$home" ip route add default via 192.168.1.1
  on "router-$home" sysctl -qw net.ipv4.ip_forward=1
  on "router-$home" iptables -t nat -A POSTROUTING -o wan -j MASQUERADE
  # As a router does: nothing comes in that nobody asked for.
  on "router-$home" iptables -A FORWARD -i wan -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  on "router-$home" iptables -A FORWARD -i wan -j DROP
  mkdir -p /etc/netns
  mkdir "/etc/netns/$home"
  folders="$folders /etc/netns/$home"
  echo "198.51.100.10 chat.example.org" > "/etc/netns/$home/hosts"
done

# line DELAY JITTER LOSS: both ways between each home and the internet.
line() {
  for home in a b; do
    on "router-$home" tc qdisc replace dev wan root netem delay "$1" "$2" loss "$3"
    on internet tc qdisc replace dev "to-router-$home" root netem delay "$1" "$2" loss "$3"
  done
}
udp() {
  for home in a b; do on "router-$home" iptables "$1" FORWARD -p udp -j DROP; done
}

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj "/CN=Test" \
  -keyout "$work/authority.key" -out "$work/authority.pem" 2> /dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=chat.example.org" \
  -keyout "$work/server.key" -out "$work/server.csr" 2> /dev/null
printf 'subjectAltName=DNS:chat.example.org\nbasicConstraints=CA:FALSE\n' > "$work/names"
openssl x509 -req -in "$work/server.csr" -CA "$work/authority.pem" -CAkey "$work/authority.key" \
  -days 2 -extfile "$work/names" -out "$work/server.pem" 2> /dev/null

mkdir "$work/db" "$work/socket"
chown postgres "$work/db" "$work/socket"
su postgres -c "$pg/initdb -D $work/db -A trust -E UTF8 --locale=C.UTF-8 > /dev/null"
su postgres -c "$pg/pg_ctl -D $work/db -w -l $work/db/log \
  -o '-c listen_addresses= -c unix_socket_directories=$work/socket' start > /dev/null"
su postgres -c "$pg/createuser -h $work/socket duydas"
su postgres -c "$pg/createdb -h $work/socket -O duydas duydas"

export DUYDAS_DATABASE_HOST="$work/socket" DUYDAS_LISTEN=0.0.0.0:443
export DUYDAS_TLS_CERTIFICATE="$work/server.pem" DUYDAS_TLS_KEY="$work/server.key"
export DUYDAS_VOICE_ADDRESS=198.51.100.10:3478
# Without the function, as its shell would be what is stopped at the end, and not the server.
ip netns exec server "$programs/duydas-server" serve > "$work/server.log" 2>&1 &
for _ in $(seq 100); do
  grep -q "voice at" "$work/server.log" && break
  sleep 0.1
done
grep -q "voice at" "$work/server.log" || { cat "$work/server.log"; exit 1; }

CALL_PASSWORD="$(openssl rand -hex 16)"
export CALL_PASSWORD
"$programs/duydas-server" user add host <<< "$CALL_PASSWORD" > /dev/null
"$programs/duydas-server" channel add talk host > /dev/null
channel="$("$programs/duydas-server" channel list | grep -oE '^ *[0-9]+' | tr -d ' ' | head -1)"
CALL_INVITE="$("$programs/duydas-server" invite add 100 1 "$channel" | grep -oE 'duydas_i_[A-Za-z0-9_-]+')"
export CALL_INVITE

number=0
# talk WHAT: one call between new users, and what each of them says of it.
talk() {
  number=$((number + 1))
  echo "== $1"
  local both=()
  for home in a b; do
    ip netns exec "$home" "$programs/internet_call" https://chat.example.org "$work/authority.pem" \
      "$home$number" "$channel" "$seconds" "$limit" > "$work/$home$number.log" 2>&1 &
    both+=($!)
  done
  if [ -n "${2:-}" ]; then "$2"; fi
  local failed=""
  for one in "${both[@]}"; do wait "$one" || failed=1; done
  cat "$work/a$number.log" "$work/b$number.log"
  [ -z "$failed" ]
}

line 10ms 2ms 0%
talk "good: 40 ms there and back, nothing lost"
line 10ms 4ms 0.25%
talk "usual: 40 ms there and back, 1 % lost there and back"
line 40ms 15ms 1.5%
talk "bad: 160 ms there and back, up to 15 ms later or sooner on each line, 3 % lost one way"
line 10ms 4ms 0.25%
udp -I
talk "usual, and both networks block UDP"
udp -D
break_line() {
  for home in a b; do
    for _ in $(seq 200); do
      grep -q "in the call" "$work/$home$number.log" && break
      sleep 0.1
    done
  done
  # The call has 5 s to settle, and is measured after that.
  sleep $((5 + seconds / 4))
  on router-a ip link set lan down
  sleep 5
  on router-a ip link set lan up
}
talk "usual, and the network of a is gone for 5 s" break_line
grep -v "serving on\|voice at" "$work/server.log" || true
