# Sharing Stellaris data with CI

Checked 27 December 2026 for the Steam edition. I found no explicit grant for distributing PDXtra’s proposed data set. That leaves the question open.

## What the terms cover

- **Stellaris.** The [Steam listing](https://store.steampowered.com/app/281990/Stellaris/) requires a [Stellaris license agreement](https://store.steampowered.com//eula/281990_eula_0). That page links to Paradox’s general agreement. It adds no terms for extracting or distributing game data.
- **Paradox.** The [User Agreement](https://legal.paradoxplaza.com/eula?locale=en) (21 January 2026, sections 1, 5 and 8) grants a personal, non-transferable license for noncommercial use. It allows installation on several computers and running the game on one at a time. It permits free, noncommercial publication of user creations, including mods, scripts and programs. The creator’s rights cover their original contribution. Paradox and third parties retain rights in their content.
- **Mods.** Paradox’s [modding rules](https://forum.paradoxplaza.com/forum/threads/updated-14-06-18-rules-for-user-made-mods-and-edits-of-pds-games.708039/) (14 June 2018) address mods discussed or promoted on its forums or listed on Steam Workshop. Rule 7 requires mods using Paradox content to restrict use to players with the corresponding game or DLC installed. The [Stellaris team applied rule 7 to portrait mods](https://store.steampowered.com/news/posts/?appids=281990&enddate=1775732439&feed=steam_community_announcements#:~:text=Notes%20for%20Modders) in Dev Diary 414b (2 April 2026). Neither source says that a machine checking a mod must have the game installed.
- **Steam.** The [Subscriber Agreement](https://store.steampowered.com/subscriber_agreement/) (10 September 2026, sections 1.B–C, 2.A and 2.G) covers third-party games. Copying, publishing or distributing even part of the content requires Valve’s prior written consent unless the agreement, game terms, rules or applicable law allow it. Section 1.C restricts account sharing. Section 4.C prohibits automated interaction with content and services on Steam. It does not discuss offline script analysis.

## Implications for the checker and compiler

| Input | What the sources leave open |
|---|---|
| Extracted game files, vanilla script bodies, localized text or assets | I found no permission to publish a standalone collection for CI. Treat data that can recreate a script body the same way, even if it uses a different format. |
| IDs, paths, parameter names, localization keys and inferred scopes | Neither agreement expressly addresses a public index of these fields. The [SDK’s checks](07-vanilla-data.md#5-redistribution-facts) limit what leaves the installation. They provide no evidence of publisher approval. |
| A copy kept by the mod author | Local analysis avoids sharing game files. Permission to install on several computers does not expressly cover uploading extracts to a hosted runner. Private access reduces exposure but leaves the copying question open. |

The [CI experiment](08-ci-without-stellaris.md) also stores parts of the game’s behavior, including call order, scope changes and conditions. Some entries retain arithmetic expressions. The SDK’s identifier filter would reject these strings. A different file extension or compression method would leave this content unchanged.

Keep private inputs out of shared caches and build artifacts. GitHub lets [pull requests from forks restore base-branch caches](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching#restrictions-for-accessing-a-cache) and [signed-in repository readers download artifacts](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts). Ordinary pull requests from forks [do not get repository secrets](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-secrets#using-secrets-in-a-workflow). GitHub [advises against running untrusted contributions on a self-hosted runner](https://docs.github.com/en/actions/reference/security/secure-use#hardening-for-self-hosted-runners).

Before publishing, ask [Paradox support](https://support.paradoxplaza.com/hc/en-us) about the exact fields, DLC coverage and recipients. Describe private hosted CI and public downloads separately. Confirm whether Steam section 2.G requires Valve’s written consent. For a Workshop dependency, check the author’s terms as well.
