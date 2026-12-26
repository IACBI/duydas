#!/bin/sh
# Builds the server's image and starts it with its database, as docs/self-hosting.md says, makes a
# user and signs in as them.
#
#     bash .github/scripts/image.sh
#
# It needs Docker with Compose, openssl and curl. The key, the certificate and the passwords are
# made for this run and are gone after it.
set -eu

folder=$(mktemp -d)
here=$(dirname "$0")/../../apps/duydas-server
# Beside the file, where Compose looks for the secrets, but not in the folder of someone's server.
cp "$here/compose.yaml" "$folder/"
mkdir "$folder/secrets"
export COMPOSE_PROJECT_NAME="duydas-image-$$"
export DUYDAS_PORT=127.0.0.1:18443
# The image of whoever runs this stays as it is.
export DUYDAS_IMAGE="duydas-server-test:$$"
finish() {
    (cd "$folder" && docker compose down --volumes --timeout 1 > /dev/null 2>&1) || true
    docker image rm "$DUYDAS_IMAGE" > /dev/null 2>&1 || true
    rm -rf "$folder"
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

docker build --file "$here/Dockerfile" --tag "$DUYDAS_IMAGE" "$here/../.."

cd "$folder"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
    -subj /CN=localhost -addext subjectAltName=DNS:localhost \
    -keyout secrets/privkey.pem -out secrets/fullchain.pem 2> /dev/null ||
    { echo "openssl made no certificate"; exit 1; }
openssl rand -hex 32 > secrets/database-password
cp secrets/fullchain.pem trusted.pem
# As the guide says, but without `sudo`.
docker run --rm --user 0 --entrypoint sh --volume ./secrets:/secrets "$DUYDAS_IMAGE" \
    -c 'chown 10001 /secrets/* && chmod 400 /secrets/*'

fail() {
    echo "$1"
    docker compose logs
    exit 1
}
docker compose up --detach --no-build --wait --quiet-pull || fail "it does not start"
tries=0
until docker compose logs server | grep -q "serving on https"; do
    tries=$((tries + 1))
    [ "$tries" -lt 30 ] || fail "it does not serve"
    sleep 1
done

password=$(openssl rand -hex 16)
echo "$password" | docker compose exec -T server duydas-server user add ada ||
    fail "there is no new user"
[ "$(docker compose exec -T server duydas-server user list)" = ada ] || fail "nobody is there"

# SignIn of duydas/v1/requests.proto: three texts, each after its field's number and its length.
sign_in() {
    printf '\012\003ada\022\040%s\032\004test' "$1" | curl --silent --output /dev/null \
        --write-out '%{http_code}' --cacert trusted.pem --data-binary @- \
        --header 'Content-Type: application/x-protobuf' https://localhost:18443/v1/sessions
}
[ "$(sign_in "$password")" = 200 ] || fail "ada cannot sign in"
[ "$(sign_in "$(openssl rand -hex 16)")" = 401 ] || fail "a wrong password is not refused"

[ "$(docker compose exec -T server id -u)" = 10001 ] || fail "it is not a user of its own"
status=$(docker compose exec -T server cat /proc/1/status)
echo "$status" | grep -Eq '^CapBnd:[[:space:]]+0+$' || fail "it could get special rights"
echo "$status" | grep -Eq '^NoNewPrivs:[[:space:]]+1$' || fail "programs may give it more rights"
docker compose exec -T --user 0 server sh -c 'echo x > /x' 2> /dev/null &&
    fail "its files can be changed"
[ "$(docker network inspect --format '{{.Internal}}' "${COMPOSE_PROJECT_NAME}_database")" = true ] ||
    fail "the database's network has a way out"
[ -z "$(docker compose port database 5432 2> /dev/null | grep -v ':0$')" ] ||
    fail "the database can be reached from outside"

# A new certificate, put there as the guide says.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
    -subj /CN=localhost -addext subjectAltName=DNS:localhost \
    -keyout new-key.pem -out new-chain.pem 2> /dev/null || fail "openssl made no certificate"
# Docker Desktop lets not even root write into a file of mode 400.
docker run --rm --user 0 --entrypoint sh --volume ./:/here "$DUYDAS_IMAGE" -c \
    'cd /here && chmod 600 secrets/*.pem && cat new-chain.pem > secrets/fullchain.pem &&
     cat new-key.pem > secrets/privkey.pem && chmod 400 secrets/*.pem' ||
    fail "the new certificate cannot be put there"
cp new-chain.pem trusted.pem
tries=0
until [ "$(sign_in "$password")" = 200 ]; do
    tries=$((tries + 1))
    [ "$tries" -lt 80 ] || fail "it does not take the new certificate"
    sleep 1
done
docker compose stop server
docker compose logs server | grep -q "stopping" || fail "it was not asked to stop"
[ "$(docker compose ps --all --format '{{.ExitCode}}' server)" = 0 ] || fail "it did not stop well"
docker image inspect --format 'the image has {{.Size}} bytes' "$DUYDAS_IMAGE"
