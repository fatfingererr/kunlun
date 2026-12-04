+++
title = "Reference"
description = "Deep references: configuration, deployment, development, error codes, protocols, the SDKs and the installation guide, in English."
template = "docs_index.html"

[extra]
kind = "reference"

[[extra.docs]]
name = "architecture"
title = "Architecture reference"
summary = "Services and responsibilities, deployment topology, the connection matrix K1 to K31, the lifecycle of an order and its reports, positions and P&L, market data, manager functions, risk control, tasks, the daily instrument master, and the reliability design."

[[extra.docs]]
name = "configuration"
title = "Configuration"
summary = "Every configuration section and key of the services, clients.toml and instruments.toml, and the Apps' connection.env and .env."

[[extra.docs]]
name = "deployment"
title = "Deployment"
summary = "The deployment model, ports and firewall rules, start-up order, time synchronisation, TLS, persistent data, monitoring, and the rollout of each function."

[[extra.docs]]
name = "development"
title = "Development"
summary = "Building and testing, running everything locally, the command-line tools and the SDK examples."

[[extra.docs]]
name = "error-codes"
title = "Error codes"
summary = "Reject codes and the error catalog of the client protocol."

[[extra.docs]]
name = "glossary-raw"
title = "Glossary (source)"
summary = "The glossary as written in the repository, with the terms the Chinese interfaces use."

[[extra.docs]]
name = "protocols/client-v1"
title = "Client protocol v1"
summary = "Client frame v1: login, messages, market data, bar and instrument master pages, targets, the risk plan, tasks and the manager protocol."

[[extra.docs]]
name = "protocols/update-v1"
title = "Update protocol v1"
summary = "The trading App's update protocol: releases, the manifest and its signature, and file downloads."

[[extra.docs]]
name = "protocols/fix-dialect"
title = "FIX dialect"
summary = "Kunlun's FIX 4.4 execution-report dialect."

[[extra.docs]]
name = "protocols/internal"
title = "Internal protocols"
summary = "The protocols between services: K2, K4 to K19, K22 to K28, K30 and K31."

[[extra.docs]]
name = "protocols/system"
title = "kunlun-system protocol"
summary = "Number ranges, control, the daily directory, the launcher, the emergency channel and the administration interface of kunlun-system."

[[extra.docs]]
name = "sdk-client"
title = "Client SDK"
summary = "The Rust SDK kunlun-client for the trading client protocol."

[[extra.docs]]
name = "sdk-manager"
title = "Manager SDK"
summary = "The Rust SDK kunlun-manager-client for the manager protocol."

[[extra.docs]]
name = "deploy"
title = "Installing on three machines"
summary = "The step-by-step installation of the services on three machines with systemd, and the MySQL test server."

[[extra.docs]]
name = "configs"
title = "Configuration files"
summary = "The configuration files of the repository and their lookup rules."
+++

These documents are deep references. They are written in English only and are the same ones the repository holds; the summary under each title says what it covers. Open the English page for the full text.
