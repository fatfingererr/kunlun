+++
title = "FAQ"
description = "Answers about what Kunlun is and is not, where the data comes from, connection packs, installing the Apps, platforms, languages and privacy."
+++

## Is this real trading? {#real-trading}

No. Kunlun is a simulator for learning, research and simulation. Its matching engines are libraries that fill orders by simple rules; it connects to no broker or exchange and executes no real trade. Orders, fills, positions, balances, banks and transfers exist only inside the simulation. Nothing it shows is investment advice. Read the {{ link(to="about/disclaimer", text="disclaimer") }}.

## Where do the prices come from? {#data}

Kunlun ships no market-data source. Its default configuration reads recorded 5-minute bars of a few securities from files, which exist only to test the parsers and to run the system offline; they are not a data product and are not kept up to date. The screenshots of this site use synthetic bars and are marked as simulated data. You can configure HTTP sources yourself, but then you must hold the rights to the data and follow the terms of its provider. Kunlun is not affiliated with any website, vendor or exchange.

## What is a connection pack? {#connection-pack}

The packages you download contain no connection settings. The person who runs the gateway you connect to (the operator) gives you a connection pack: `connection.env` (the address, the backup ports) and `certs/ca.pem` (the certificate of the gateway's private certificate authority), plus an account and a first password. Put both files next to the program, and confirm the SHA-256 of `ca.pem` with the operator through another channel. If you run everything yourself, {{ link(to="getting-started", text="Getting started") }} shows how to make them.

## Windows says "Windows protected your PC", macOS refuses to open the App. Why? {#smartscreen}

The packages are not code-signed with an Authenticode certificate or an Apple Developer ID. On Windows choose "More info", then "Run anyway"; on macOS remove the quarantine mark of the unpacked folder once with `xattr -dr com.apple.quarantine <folder>`. Verify the download first, as {{ link(to="downloads", text="Downloads") }} describes.

## Which platforms are supported? {#platforms}

| Component | Supported | Experimental |
|---|---|---|
| Services, `kunlun-cli`, `kunlun-secret` | Linux (deployed with systemd); Windows for development | |
| Trading terminal | Windows, macOS | Linux desktops |
| Manager App | Windows | macOS, Linux desktops |

## Which languages do the Apps speak? {#languages}

English and Simplified Chinese; the trading App starts in English and **Settings** switches it. The App embeds a GB2312 subset of its Chinese font, so it cannot show Traditional Chinese. This site, the README, the disclaimer and the getting-started guide also exist in Traditional Chinese.

## Does the App send my data anywhere? {#privacy}

The Apps connect only to the gateway named in their `connection.env`; the trading App checks that same gateway for updates. Settings, logs and cache are kept next to the executable. If you tick **Remember account and password**, the password is saved in plain text in the `.env` next to the executable. This site loads no third-party scripts, fonts or analytics and sets no cookies; GitHub Pages itself keeps access logs.

## Can I trade other people's money with it? {#other-peoples-money}

No. Kunlun must not be used to manage money that belongs to others or to run a regulated business such as brokerage, asset management, a trading venue or the redistribution of market data. Whoever adapts it for live trading is solely responsible for the licenses and approvals the law and the data providers require.

## What does the project cost, and under which license? {#license}

Kunlun is free and open source under the {{ link(to="about/license", text="MIT License") }}. It has a single maintainer working on a best-effort basis, with no commitment to response times.

## How do I report a bug or a security problem? {#reporting}

Open an issue on GitHub for bugs and questions. Report vulnerabilities privately through GitHub's private vulnerability reporting, never in a public issue; see {{ link(to="about/security", text="Security") }} and {{ link(to="about/contributing", text="Contributing") }}.
