# Sourced by the official image's entrypoint on first initialization (keep this file
# non-executable), which provides docker_process_sql.
# Creates the integration-test database and its account, with privileges limited to kunlun_test.*.
kunlun_test_pw="$(cat "${KUNLUN_TEST_PASSWORD_FILE}")"
docker_process_sql --database=mysql <<-EOSQL
  CREATE DATABASE IF NOT EXISTS kunlun_test CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
  CREATE USER IF NOT EXISTS 'kunlun_test'@'%' IDENTIFIED BY '${kunlun_test_pw}' REQUIRE SSL;
  GRANT ALL PRIVILEGES ON kunlun_test.* TO 'kunlun_test'@'%';
EOSQL
unset kunlun_test_pw
