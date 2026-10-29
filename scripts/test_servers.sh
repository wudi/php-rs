#!/bin/bash
# Test databases for the PDO drivers (TODO P0.3).
#
# `up` starts MySQL, PostgreSQL and SQL Server on non-default ports so they
# never collide with a developer's own servers, then exports the variables
# php-src's pdo_* tests read. Source it to get them into the current shell:
#
#   . scripts/test_servers.sh up
#   REF_PHP=/opt/homebrew/bin/php python3 -I scripts/phpt.py -j 8 -t 60 \
#       /Users/eagle/Sourcecode/php-src/ext/pdo_pgsql/tests
#
# `down` removes the containers; `status` prints what is reachable.
# Ports: pg 55432, mysql 53306, mssql 51433 (1433/UDP is often taken on macOS).
set -u

PG_PORT=55432
MYSQL_PORT=53306
MSSQL_PORT=51433
PG_PASS=postgres
MSSQL_PASS='phpRs!Passw0rd'

wait_for() { # name, probe command
    local name=$1 probe=$2 i
    for i in $(seq 1 60); do
        if eval "$probe" >/dev/null 2>&1; then
            echo "  $name ready"
            return 0
        fi
        sleep 2
    done
    echo "  $name did NOT become ready" >&2
    return 1
}

up() {
    docker rm -f php-rs-pg php-rs-mysql php-rs-mssql >/dev/null 2>&1
    docker run -d --name php-rs-pg -e POSTGRES_PASSWORD=$PG_PASS \
        -e POSTGRES_USER=postgres -e POSTGRES_DB=test \
        -p $PG_PORT:5432 postgres:16-alpine >/dev/null
    docker run -d --name php-rs-mysql -e MYSQL_ALLOW_EMPTY_PASSWORD=yes \
        -e MYSQL_DATABASE=test -p $MYSQL_PORT:3306 mysql:latest >/dev/null
    # azure-sql-edge is the only SQL Server build with an arm64 manifest;
    # the 2022 image is amd64-only. FreeTDS (libsybdb, what pdo_dblib links)
    # is used as the client rather than sqlcmd, which the image no longer ships.
    docker run -d --name php-rs-mssql -e ACCEPT_EULA=Y \
        -e SA_PASSWORD="$MSSQL_PASS" -e MSSQL_PID=Developer \
        -p $MSSQL_PORT:1433 mcr.microsoft.com/azure-sql-edge:latest >/dev/null

    wait_for postgres "docker exec php-rs-pg pg_isready -U postgres" || return 1
    wait_for mysql "docker exec php-rs-mysql mysqladmin ping -uroot" || return 1
    # caching_sha2_password over TCP needs a real account; root@% with an empty
    # password races the server's own user-table bootstrap.
    docker exec php-rs-mysql mysql -uroot -e "
        CREATE USER IF NOT EXISTS 'phpt'@'%' IDENTIFIED BY 'phpt';
        GRANT ALL ON *.* TO 'phpt'@'%' WITH GRANT OPTION;
        FLUSH PRIVILEGES;" >/dev/null 2>&1
    wait_for mssql "printf 'select 1;\ngo\n' | tsql -H 127.0.0.1 -p $MSSQL_PORT -U sa -P '$MSSQL_PASS'" || return 1
    # SQL Edge ships no `test` database, and dblib reports a login failure
    # rather than "unknown database" when it is missing.
    printf 'IF DB_ID(\x27test\x27) IS NULL CREATE DATABASE test;\ngo\n' \
        | tsql -H 127.0.0.1 -p $MSSQL_PORT -U sa -P "$MSSQL_PASS" >/dev/null 2>&1

    export PDO_MYSQL_TEST_DSN="mysql:host=127.0.0.1;port=$MYSQL_PORT;dbname=test"
    export PDO_MYSQL_TEST_USER=phpt
    export PDO_MYSQL_TEST_PASS=phpt
    export PDO_MYSQL_TEST_HOST=127.0.0.1
    export PDO_MYSQL_TEST_PORT=$MYSQL_PORT
    export PDO_MYSQL_TEST_DB=test
    # ext/mysqli reads its own names (tests/connect.inc), not the PDO ones
    export MYSQL_TEST_HOST=127.0.0.1
    export MYSQL_TEST_PORT=$MYSQL_PORT
    export MYSQL_TEST_USER=phpt
    export MYSQL_TEST_PASSWD=phpt
    export MYSQL_TEST_DB=test
    export MYSQL_TEST_ENGINE=InnoDB

    export PDO_PGSQL_TEST_DSN="pgsql:host=127.0.0.1;port=$PG_PORT;dbname=test"
    export PDO_PGSQL_TEST_USER=postgres
    export PDO_PGSQL_TEST_PASS=$PG_PASS
    # ext/pgsql reads a libpq connection string of its own
    # (tests/inc/config.inc), defaulting to port 5432.
    export PGSQL_TEST_CONNSTR="host=127.0.0.1 port=$PG_PORT dbname=test user=postgres password=$PG_PASS"
    export PGHOST=127.0.0.1
    export PGPORT=$PG_PORT
    export PGUSER=postgres
    export PGPASSWORD=$PG_PASS
    export PGDATABASE=test

    export PDO_DBLIB_TEST_DSN="dblib:host=127.0.0.1:$MSSQL_PORT;dbname=test"
    export PDO_DBLIB_TEST_USER=sa
    export PDO_DBLIB_TEST_PASS="$MSSQL_PASS"

    echo "exported PDO_{MYSQL,PGSQL,DBLIB}_TEST_* and PG*"
}

down() {
    docker rm -f php-rs-pg php-rs-mysql php-rs-mssql >/dev/null 2>&1
    echo "removed php-rs-pg php-rs-mysql php-rs-mssql"
}

status() {
    docker ps --filter name=php-rs- --format '{{.Names}} {{.Status}} {{.Ports}}'
}

case ${1:-} in
    up) up ;;
    down) down ;;
    status) status ;;
    *) echo "usage: $0 {up|down|status}  (source it for 'up':  . $0 up)" >&2; exit 2 ;;
esac
