# Security Policy

## Privacy Guarantee
Talkist processes all audio locally on your machine. Spoken transcripts are never sent over the network and are never written to logs in normal operation.

## Release & Update Verification
- All update manifests (`update*.json`) are signed with Ed25519 via `minisign` and verified before downloading artifacts.
- Downloaded packages and the first-run speech model are verified against expected SHA-256 digests before extraction or installation.
- macOS releases are Developer ID signed, Hardened Runtime enabled, notarized by Apple, and verified against Talkist's designated Apple Team ID during updates.

## Reporting a Vulnerability
Please report security issues privately by emailing `daniel@danieldelaney.net` or opening a private GitHub Security Advisory on `danieldelaney/talkist`.
