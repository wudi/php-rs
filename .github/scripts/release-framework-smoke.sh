#!/usr/bin/env bash
# Check the same Linux image contents that will be published, not a test build.
set -euo pipefail

image=${1:?usage: release-framework-smoke.sh IMAGE}
work=$(mktemp -d)
network=phprs-smoke-$$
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

app_php() {
    local directory=$1
    shift
    docker exec -w "$directory" "$app" php-rs "$@"
}

create_project() {
    app_php /work composer create-project --no-interaction --no-dev --prefer-dist "$@"
}

app_url() {
    printf 'http://%s' "$(docker port "$app" "$1/tcp")"
}

wait_for_http() {
    local url=$1 output=$2 attempt
    for ((attempt=0; attempt<30; attempt++)); do
        if curl --max-time 10 -fsSL "$url" -o "$output"; then
            return 0
        fi
        sleep 1
    done
    echo "No successful response from $url" >&2
    return 1
}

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
    --user "$(id -u):$(id -g)" -e HOME=/tmp \
    -p 127.0.0.1::8080 -p 127.0.0.1::8081 -p 127.0.0.1::8082 \
    -p 127.0.0.1::8083 -p 127.0.0.1::8084 -p 127.0.0.1::8787 \
    -v "$work:/work" \
    --entrypoint sleep "$image" infinity >/dev/null
wp_url=$(app_url 8080)

curl --retry 3 --max-time 90 -fsSL https://wordpress.org/wordpress-6.9.4.tar.gz -o "$work/wordpress.tar.gz"
tar -xzf "$work/wordpress.tar.gz" -C "$work"
sed -e 's/database_name_here/frameworks/' -e 's/username_here/frameworks/' \
    -e "s/password_here/$password/" -e 's/localhost/mysql/' \
    "$work/wordpress/wp-config-sample.php" > "$work/wordpress/wp-config.php"
docker exec "$app" php-rs -S 0.0.0.0:8080 -t /work/wordpress >"$work/wordpress.log" 2>&1 &
wait_for_http "$wp_url/wp-admin/install.php" "$work/installer.html"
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
create_project --no-scripts laravel/laravel laravel 13.0.0
sed 's/^DB_CONNECTION=.*/DB_CONNECTION=mysql/' "$work/laravel/.env.example" > "$work/laravel/.env"
cat >> "$work/laravel/.env" <<CONFIG

DB_HOST=mysql
DB_PORT=3306
DB_DATABASE=frameworks
DB_USERNAME=frameworks
DB_PASSWORD=$password
CONFIG
app_php /work/laravel artisan package:discover --ansi
app_php /work/laravel artisan key:generate --force
app_php /work/laravel artisan migrate --force --no-interaction
app_php /work/laravel -S 0.0.0.0:8081 -t public >"$work/laravel.log" 2>&1 &
wait_for_http "$(app_url 8081)/" "$work/laravel-home.html"
grep -Fq '<title>Laravel</title>' "$work/laravel-home.html"
echo 'Laravel: Composer install, MySQL migrations and homepage passed'

# The Demo feed exercises routing, Twig and Doctrine against the bundled SQLite fixture.
create_project --no-scripts symfony/symfony-demo symfony 3.1.0
cp "$work/symfony/.env.local.demo" "$work/symfony/.env.local"
docker exec -w /work/symfony -e APP_ENV=prod "$app" \
    php-rs -S 0.0.0.0:8082 -t public >"$work/symfony.log" 2>&1 &
wait_for_http "$(app_url 8082)/en/blog/rss.xml" "$work/symfony-rss.xml"
grep -Fq '<title>Symfony Demo blog</title>' "$work/symfony-rss.xml"
grep -Fq '<item>' "$work/symfony-rss.xml"
echo 'Symfony: Composer install and SQLite-backed RSS feed passed'

create_project codeigniter4/appstarter codeigniter 4.7.6
app_php /work/codeigniter spark serve --host 0.0.0.0 --port 8083 >"$work/codeigniter.log" 2>&1 &
wait_for_http "$(app_url 8083)/" "$work/codeigniter-home.html"
grep -Fq '<title>Welcome to CodeIgniter 4!</title>' "$work/codeigniter-home.html"
echo 'CodeIgniter: Composer install, Spark server and homepage passed'

# The official Basic archive includes the front-end assets from Asset Packagist.
curl --retry 3 --max-time 90 -fsSL \
    https://github.com/yiisoft/yii2/releases/download/2.0.55/yii-basic-app-2.0.55.tgz \
    -o "$work/yii-basic-app.tgz"
(cd "$work"; printf '%s\n' \
    '561ac54e9393d1624fc71c64e5ad8d0de7631bfe644402872f679c12f421e6f2  yii-basic-app.tgz' \
    | shasum -a 256 --check)
tar -xzf "$work/yii-basic-app.tgz" -C "$work"
sed "s/'cookieValidationKey' => ''/'cookieValidationKey' => '$password'/" \
    "$work/basic/config/web.php" > "$work/basic/config/web.smoke.php"
mv "$work/basic/config/web.smoke.php" "$work/basic/config/web.php"
app_php /work/basic -S 0.0.0.0:8084 -t web >"$work/yii2.log" 2>&1 &
wait_for_http "$(app_url 8084)/" "$work/yii2-home.html"
grep -Fq '<title>My Yii Application</title>' "$work/yii2-home.html"
echo 'Yii2: Basic application and homepage passed'

create_project workerman/webman webman 2.2.3
# One HTTP worker is enough to exercise Workerman and keeps CI process usage small.
sed 's/cpu_count() \* 4/1/' "$work/webman/config/process.php" > "$work/webman/config/process.smoke.php"
mv "$work/webman/config/process.smoke.php" "$work/webman/config/process.php"
app_php /work/webman start.php start >"$work/webman.log" 2>&1 &
wait_for_http "$(app_url 8787)/" "$work/webman-home.html"
grep -Fq 'https://www.workerman.net/wellcome' "$work/webman-home.html"
echo 'Webman: Composer install, Workerman server and homepage passed'
