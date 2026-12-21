### Bug fixes
- fix: when the first update address answers with a page instead of the update list, or does not answer within 8 seconds, the DAW now asks the second one instead of skipping the update check
- fix: dependency security updates: serde_json (three advisories), quinn-proto and the vite build tool, and pin-project-lite off a withdrawn version

### Improvements
- improve: the DAW and its launcher look for updates on hardwavestudios.com first and on GitHub second, and download the update from the address that answered; an update is still installed only when our own key signed it
- improve: Help, Release notes and Report a bug open our own site (guides, changelog and the bug form) instead of GitHub
- improve: the security page of each release now carries its own copies of the dependency rules, the revoked signing keys and the vulnerability history
