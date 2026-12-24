# A tour of hgem

From two files and a short meeting to answers with their sources, all on your computer. It takes about
ten minutes plus the downloads. [cli.md](cli.md) explains every command.

You need `hgem` with the build feature `audio` ([Install](cli.md#1-install)) and about 5 GB of
space. The tour uses an index of its own, so yours stays as it is:

```bash
export HG_MODELS_DIR="$HOME/Library/Application Support/hiddengems/models"   # macOS, keeps the models
export HG_DATA_DIR="$(mktemp -d)"
cd "$HG_DATA_DIR"
```

## Get the models

```bash
hgem setup
hgem models download silero-vad
hgem models download parakeet
hgem models download speakers
```

`setup` asks before it downloads the models for search and answers. The other three are for
meetings. From here on nothing needs the internet.

## Ask your files

```bash
mkdir files
echo "The office lease ends on 30 June 2029. The notice period is six months." > files/lease.md
echo "The pilot price is 18 dollars per seat each month until the end of March." > files/pilot.md
hgem ingest files
```

Search finds passages by what they mean, also in another language:

```bash
hgem search "Wann läuft der Mietvertrag aus?"
```

An answer names the files it comes from:

```bash
hgem ask "How long before the lease ends do we have to give notice?"
```

`--doc` answers from one document only, by the id that `ingest` and `search` print. The same question then
has two answers. Put your ids in place of these:

```bash
hgem ask --doc lease-e0572754db09 "When does it end?"
hgem ask --doc pilot-e0770604eb9e "When does it end?"
```

## Record a meeting

```bash
hgem record --name "Pilot call"
```

Say a few sentences, for example:

> We ship version two on the ninth of January, not in December. I will write the release notes by
> Wednesday. The price stays at forty nine euros per year.

Press Ctrl-C. The transcript is printed, and is in the index like any file. If you would rather not talk,
let the Mac do it:

```bash
say -o talk.wav --data-format=LEI16@16000 "We ship version two on the ninth of January, not in December. I will write the release notes by Wednesday. The price stays at forty nine euros per year."
hgem transcribe talk.wav --name "Pilot call"
```

## Work with it

```bash
hgem meetings list
hgem insights last
hgem insights last "What does it cost?"
```

Write down two words, and let the model complete them from what was said. Your own text stays as it is:

```bash
printf -- "- ship date\n- price\n" > notes.txt
hgem meetings notes last notes.txt --enhance
hgem meetings show last
```

A question now finds the meeting and the files together:

```bash
hgem ask "What do we charge, and until when?"
```

A small model makes mistakes. Check names, numbers and dates in the transcript.

## Clean up

Everything of the tour is in one folder, except the models:

```bash
cd && rm -r "$HG_DATA_DIR" && unset HG_DATA_DIR HG_MODELS_DIR
```
