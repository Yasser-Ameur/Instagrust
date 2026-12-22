# Security policy

## Supported versions

This project is at 0.1.0, its first release. Security fixes go into the `main` branch and the latest release. Older releases will not be patched. Once there is a 1.0 release, this section will list the lines that still get fixes.

## Reporting a vulnerability

Report it privately through GitHub. Open the Security tab of this repository, choose "Report a vulnerability", and fill in the form. Only the maintainers can read what you send there.

Please do not open a public issue, pull request or discussion for a vulnerability, and do not post it anywhere else before a fix is out.

A good report contains:

- what is affected: the crate, the web app screen or the deployment file, and the version or commit
- the steps to reproduce it, or a proof of concept that is as small as you can make it
- what an attacker gains and what they need first (an account, a position on the network, access to the server)
- your suggestion for a fix, if you have one

## What to expect

You will get an acknowledgement within 7 days. After that the maintainers confirm or reject the report, tell you which, and keep you informed until a fix is released. The aim is a fix within 90 days of the report, sooner for anything that exposes message content, keys or other users' data. You will be credited in the release notes unless you ask not to be.

## Scope

The threat model in [`docs/spec/THREAT-MODEL.md`](docs/spec/THREAT-MODEL.md) lists the assets, the attackers and the threats the design answers. A report is in scope when it shows one of those protections failing, or a threat the document does not cover. That includes the server, the web app, the MLS chat implementation, the media pipeline and the files under `deploy/`.

Out of scope: findings against a deployment you do not run, denial of service that needs more traffic than one ordinary client can send, social engineering, and weaknesses in third party software that are already public and are not made worse by how this project uses them (report those upstream).

## No bounty

This is a volunteer project. There is no bug bounty and no paid reward.
