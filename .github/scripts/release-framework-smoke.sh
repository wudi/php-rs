#!/usr/bin/env bash
# Check the same Linux image contents that will be published, not a test build.
set -euo pipefail

image=${1:?usage: release-framework-smoke.sh IMAGE}
work=$(mktemp -d)
network=phprs-smoke-$BASHPID
db=$network-db
app=$network-app
password=$(python3 -c 'import secrets; print(secrets.token_hex(16))')

cleanup() {
    local status=$?
    trap - EXIT
    if (( status != 0 )); then
        docker logs "$app" >&2 2>/dev/null || :
        docker logs "$db" >&2 2>/dev/null || :
        for log in "$work/"*.log; do [[ ! -f "$log" ]] || cat "$log" >&2; done
    fi
    docker rm -f "$app" "$db" >/dev/null 2>&1 || :
    docker network rm "$network" >/dev/null 2>&1 || :
    rm -rf "$work"
    exit "$status"
}
trap cleanup EXIT

docker network create "$network" >/dev/null
docker run -d --name "$db" --network "$network" --network-alias mysql \
    -e MYSQL_ROOT_PASSWORD="$password" -e MYSQL_DATABASE=frameworks \
    -e MYSQL_USER=frameworks -e MYSQL_PASSWORD="$password" mysql:8.4 >/dev/null
ready=false
for ((i=0; i<90; i++)); do
    if docker exec -e MYSQL_PWD="$password" "$db" mysql \
        -h127.0.0.1 -uframeworks frameworks -e 'SELECT 1' >/dev/null 2>&1; then
        ready=true
        break
    fi
    sleep 2
done
"$ready"

docker run -d --name "$app" --network "$network" \
    --user "$(id -u):$(id -g)" -e HOME=/tmp -e DB_TEST_PASSWORD="$password" \
    -p 127.0.0.1::8080 -p 127.0.0.1::8081 -v "$work:/work" \
    --entrypoint sleep "$image" infinity >/dev/null
wp_url=http://$(docker port "$app" 8080/tcp)
laravel_url=http://$(docker port "$app" 8081/tcp)

curl --retry 3 --max-time 90 -fsSL https://wordpress.org/wordpress-6.9.4.tar.gz -o "$work/wordpress.tar.gz"
tar -xzf "$work/wordpress.tar.gz" -C "$work"
cp "$work/wordpress/wp-config-sample.php" "$work/wordpress/wp-config.php"
sed -i -e 's/database_name_here/frameworks/' -e 's/username_here/frameworks/' \
    -e "s/password_here/$password/" -e 's/localhost/mysql/' "$work/wordpress/wp-config.php"
docker exec "$app" php-rs -S 0.0.0.0:8080 -t /work/wordpress >"$work/wordpress.log" 2>&1 &
for ((i=0; i<30; i++)); do
    if curl --max-time 10 -fsS "$wp_url/wp-admin/install.php" -o "$work/installer.html"; then break; fi
    sleep 1
done
grep -Fq 'weblog_title' "$work/installer.html"
curl --max-time 60 -fsS "$wp_url/wp-admin/install.php?step=2" \
    --data-urlencode 'weblog_title=php-rs WordPress smoke test' \
    --data-urlencode 'user_name=smoke-admin' \
    --data-urlencode "admin_password=$password" \
    --data-urlencode "admin_password2=$password" \
    --data-urlencode 'admin_email=smoke@example.test' \
    --data-urlencode 'blog_public=0' -o "$work/wordpress-install.html"
curl --max-time 30 -fsSL "$wp_url/" -o "$work/wordpress-home.html"
grep -Fq 'Hello world!' "$work/wordpress-home.html"
echo 'WordPress: installer and database-backed homepage passed'

# Use the stock application and its real MySQL migrations; do not mock PDO.
docker exec -w /work "$app" php-rs composer create-project \
    --no-interaction --no-dev --no-scripts --prefer-dist laravel/laravel laravel 13.0.0
cd "$work/laravel"
cp .env.example .env
cat >> .env <<CONFIG

DB_HOST=mysql
DB_PORT=3306
DB_DATABASE=frameworks
DB_USERNAME=frameworks
DB_PASSWORD=$password
CONFIG
sed -i 's/^DB_CONNECTION=.*/DB_CONNECTION=mysql/' .env
laravel() { docker exec -w /work/laravel "$app" php-rs "$@"; }
laravel artisan package:discover --ansi
laravel artisan key:generate --force
laravel artisan migrate --force --no-interaction
docker exec -w /work/laravel "$app" php-rs -S 0.0.0.0:8081 -t public >"$work/laravel.log" 2>&1 &
for ((i=0; i<30; i++)); do
    if curl --max-time 10 -fsS "$laravel_url/" -o "$work/laravel-home.html"; then break; fi
    sleep 1
done
grep -Fq '<title>Laravel</title>' "$work/laravel-home.html"
echo 'Laravel: Composer install, MySQL migrations and homepage passed'
