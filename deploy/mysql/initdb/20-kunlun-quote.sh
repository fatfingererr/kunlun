# Sourced by the official image's entrypoint on first initialization (keep this file
# non-executable), which provides docker_process_sql. Runs after the entrypoint created the
# kunlun account.
# Creates the market-data database of kunlun-quote and its account, with privileges limited to
# kunlun_quote.*, and lets kunlun-data's account read it (bar pages for the gateway).
kunlun_quote_pw="$(cat "${KUNLUN_QUOTE_PASSWORD_FILE}")"
docker_process_sql --database=mysql <<-EOSQL
  CREATE DATABASE IF NOT EXISTS kunlun_quote CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
  CREATE USER IF NOT EXISTS 'kunlun_quote'@'%' IDENTIFIED BY '${kunlun_quote_pw}' REQUIRE SSL;
  GRANT ALL PRIVILEGES ON kunlun_quote.* TO 'kunlun_quote'@'%';
  GRANT SELECT ON kunlun_quote.* TO 'kunlun'@'%';
EOSQL
unset kunlun_quote_pw
