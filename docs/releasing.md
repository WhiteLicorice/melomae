# Releasing Melomae

This page tells the owner how to make a release. The job does the build. The owner gives the go.

## First stable release

The owner makes the first stable release by hand. No schedule publishes before that go.

1. Open **Actions**. Open **release**. Select **Run workflow**.
2. Set **publish** to on. Publish off is the default. Publish off builds and checks only.
3. Type `0.1.0` in **version** for the first release. An empty version bumps the file version. The first release then takes the next patch number.
4. Run the workflow. The job builds all platforms. It makes the tag. It publishes the release.

Or push a tag by hand. The tag command stands in "Make a release by hand" below. A hand tag must stand on a `master` commit. The files must carry that version. The commit must pass the verify run.

Both schedules stop in the plan until a first stable release stands published. The plan prints one line and stops. It builds nothing. It makes no tag.

## The two channels

| Channel | Start | Version | GitHub release |
| --- | --- | --- | --- |
| Nightly | Each night at 02:00 Philippine time. The cron field is `0 18 * * *` UTC. | The next patch plus the date. Example: `0.1.1-nightly.20270108`. | Pre-release. Never latest. |
| Stable | Each Friday at 00:00 Philippine time. The cron field is `0 16 * * 4` UTC. | The last stable version plus one patch. Example: `0.1.1`. | Full release. Latest. |

Philippine time is UTC+8. It has no daylight saving change. GitHub starts a schedule late at a full hour. A few minutes past the hour is fine.

A nightly stands below the next stable in version order. `0.1.0` is below `0.1.1-nightly.20270108`. That version is below `0.1.1`. A minor stable does not change the nightly base. The nightly base is the next patch of the newest published stable release. A stable tag with no release does not move the base. Example: `v0.1.0` stands published and `v0.1.1` failed. The nightly is still `v0.1.1-nightly.<date>`. The `v0.1.1` tag can still publish. A nightly stops when the head commit has that published stable release.

A manual nightly start with publish on before the first stable release publishes a pre-release nightly. It never becomes latest. Leave publish off for a manual nightly start until the first stable release stands published.

A stable tag with no release at an older commit does not stop the weekly job. The weekly plan steps over it. It takes the next patch after the newest stable tag. A stable tag at the head commit repairs at its own version.

Nightly pre-releases stand on the releases page. The download links point at the stable channel. One line in the README says where nightlies stand.

## Which number goes up

Use semantic versioning 2.0.0. A release tag has a leading `v`.

- Raise the major number for a break that users must handle.
- Raise the minor number for a new feature.
- Raise the patch number for a fix.

One patch is the default. A weekly stable run raises the patch. A manual start takes patch, minor, or major.

A plain tag for `v0.x` is a full release. It becomes latest. The address `releases/latest` skips pre-releases. The download links use that address. Only a suffix makes a pre-release. Examples are `-rc.1` and `-nightly.20270108`.

## Set the version in the files

One script sets the version in each file. Run it from the repository root:

```bash
python tools/set_version.py 0.1.1
```

The script writes the workspace version in `Cargo.toml`. It writes the package version in `src-tauri/Cargo.toml`. It writes `package.json`. It writes `src-tauri/tauri.conf.json`. It writes the two tools project files. The crates take the workspace version. They hold no literal of their own.

Check the files with one command:

```bash
python tools/set_version.py --check 0.1.1
```

Commit the file change before a hand tag. The job compares the tag with each file. It stops and names the file and both values when they differ.

A scheduled job makes no version commit. The default branch stays as it is. The job sets the version in its build at run time.

## Make a release by hand

Put the tag on a commit of `master`. The commit must pass the verify run. Then run:

```bash
git tag v0.1.1
git push origin v0.1.1
```

A hand tag must stand above the last stable version. The job refuses a tag that goes back.

Or start **release** by hand in Actions. Leave publish off for a dry build. Set publish on for the manual stable. Set the bump part in the `bump` input. The default part is patch.

Hold on. Wait for the owner's go before a hand tag or a publish start. The owner tests the build first. The job is on. Only the owner's go starts a real release.

## What the job does

The release job runs in this order:

1. **Resolve.** The job reads the tag or the plan inputs. It checks the version form. It checks the files. On a publish run it checks that the commit stands on `master`. It also checks that the version stands above every published release.
2. **Gate.** The job reads the verify result for the exact commit. It waits for a run that still goes. The wait limit is 30 minutes. A red result stops the release.
3. **Builds.** The job calls `windows-installer.yml` and `linux-packages.yml`. Those workflows build the Windows installer. They build the Linux `.deb` and the AppImage. They run the payload checks. They run the install checks. They run the end-to-end walks.
4. **Publish.** Only a publish run reaches this step. The job makes the draft of the tag, or fills a draft of an earlier run. It uploads the three packages and `SHA256SUMS.txt`. Then it publishes the draft.

Only the publish job has `contents: write` in the release workflow. A channel workflow that calls it grants `contents: write` to the calling job. A called workflow can only downgrade token permissions. So the grant must stand at the caller. The publish job is the only job that uses it. Each action is pinned by its full SHA.

The two channel workflows share one concurrency group. The release workflow has no workflow group. A called run that asks for its caller's group deadlocks and GitHub cancels it. The publish job holds one group for each tag. No run cancels another run in its publish step.

A documentation-only commit skips the long verify job. The verify run ends through the docs job with a success conclusion. The gate reads the run conclusion. That case goes on.

A push to `build/release-**` is a proof run. It builds and checks only. It never publishes. It has no verify run, by design.

## File names and checksums

Each package name carries the version and the platform:

- `Melomae_0.1.0_x64-setup.exe`
- `Melomae_0.1.0_amd64.deb`
- `Melomae_0.1.0_amd64.AppImage`

The release carries one `SHA256SUMS.txt` file. It holds one hash line for each package. `INSTALLING.md` tells the user how to check a download against it.

A Debian version with a hyphen sorts above the plain version. The nightly deb form uses `~` in place of the hyphen. Example: `0.1.1~nightly.20270108`. That form sorts below `0.1.1` for apt. The AppImage name carries the same form. The Windows installer name carries the nightly form with the hyphen.

## After a failure

| Stop point | What stands | Next step |
| --- | --- | --- |
| Resolve or gate | No new release | Fix the cause. Run the job again. |
| A build or a check | No new release | Fix the cause. Run the job again. |
| Upload to the draft | An unpublished draft | Run the job again for the same tag. The job fills the draft. |
| After the publish step | A published release | The job stops on a later run. It touches no published release. |

A failed run leaves no published release. A second run of the same tag repairs a draft. The job replaces each old file on the draft. It sets the target commit again. No old file stays on the draft.

A hand tag on a wrong commit stands in the way. Delete the tag and make a new one only before a release stands published:

```bash
git tag -d v0.1.1
git push origin :refs/tags/v0.1.1
```

Then tag the right commit.

## Nightly housekeeping

The nightly job keeps the newest seven nightly releases. It deletes older nightly releases with their tags. It deletes only tags of the exact nightly form. A nightly tag ends with `-nightly.` and a valid date. The delete step checks each tag once more before it deletes. The step never touches a stable release.

A nightly text is one line plus the commits since the last stable. A stable text lists what changed since the last stable. A file at `docs/releases/vX.Y.Z.md` takes the place of the generated text for that version.
