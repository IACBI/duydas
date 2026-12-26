#!/bin/sh
# Runs the tests against the oldest and the newest PostgreSQL that is supported, each in a
# container of its own: over TCP, over TCP with TLS, and over a Unix socket. The server is tested
# over TCP only.
#
#     bash .github/scripts/postgres.sh
#
# It needs Linux, Docker, cargo and openssl. The password, the key and the certificate are made for
# this run and are gone after it.
set -eu

folder=$(mktemp -d)
name="duydas-postgres-$$"
finish() {
    docker rm -f "$name" > /dev/null 2>&1 || true
    # The image gives the socket's folder to its own user, so only root can empty it.
    docker run --rm -v "$folder:/made" postgres:19-alpine sh -c 'rm -rf /made/socket*' || true
    rm -rf "$folder" || true
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
    -subj /CN=localhost -addext subjectAltName=DNS:localhost \
    -addext extendedKeyUsage=serverAuth \
    -keyout "$folder/server.key" -out "$folder/server.crt" 2> /dev/null
cat > "$folder/tls.sh" << 'END'
cp /made/server.crt /made/server.key "$PGDATA/"
chmod 600 "$PGDATA/server.key"
echo "ssl = on" >> "$PGDATA/postgresql.conf"
END
# The database runs as a user of the container, who has to read these and write the socket.
chmod 755 "$folder"
chmod 644 "$folder"/*
DUYDAS_TEST_POSTGRES_PASSWORD=$(openssl rand -hex 16)
export DUYDAS_TEST_POSTGRES_PASSWORD
export DUYDAS_REQUIRE_POSTGRES=1
export POSTGRES_PASSWORD="$DUYDAS_TEST_POSTGRES_PASSWORD"

for version in 15 19; do
    socket="$folder/socket$version"
    mkdir -m 777 "$socket"
    # Many servers are tested at a time, and each may have about 20 connections.
    docker run -d --name "$name" -p 127.0.0.1:15432:5432 \
        -e POSTGRES_PASSWORD -e POSTGRES_USER=duydas \
        -e POSTGRES_INITDB_ARGS=--auth-local=scram-sha-256 \
        -v "$folder:/made:ro" -v "$folder/tls.sh:/docker-entrypoint-initdb.d/tls.sh:ro" \
        -v "$socket:/var/run/postgresql" \
        "postgres:$version-alpine" -c max_connections=500 > /dev/null
    # Only over TCP, where it does not listen yet while it is set up.
    tries=0
    until docker exec "$name" pg_isready -q -h localhost; do
        tries=$((tries + 1))
        if [ "$tries" = 60 ]; then
            docker logs "$name"
            exit 1
        fi
        sleep 1
    done

    echo "PostgreSQL $version over TCP"
    DUYDAS_TEST_POSTGRES="localhost 15432 duydas duydas" \
        cargo test --locked -p duydas-postgres --test database
    echo "The server on PostgreSQL $version"
    DUYDAS_TEST_POSTGRES="localhost 15432 duydas duydas" \
        DUYDAS_TEST_POSTGRES_CONTAINER="$name" \
        cargo test --locked -p duydas-server --test store --test account --test gateway --test web \
            --test program --test client --test invite
    echo "PostgreSQL $version over TLS"
    DUYDAS_TEST_POSTGRES="localhost 15432 duydas duydas" \
        DUYDAS_TEST_POSTGRES_AUTHORITY="$folder/server.crt" \
        cargo test --locked -p duydas-postgres --test database
    echo "PostgreSQL $version over a Unix socket"
    DUYDAS_TEST_POSTGRES="$socket 5432 duydas duydas" \
        cargo test --locked -p duydas-postgres --test database
    docker rm -f "$name" > /dev/null
done
