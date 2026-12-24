# Release highlights

`vX.Y.Z.md` is the Highlights section of that release's notes.
`release/notes.py` puts it after Downloads and before the collapsed All changes
list. Without a highlights file, the list stays open. Collab's first start on
the release shows the first sentence of the first 5 items. `next.md` collects
the items of the next release; rename it when the version is set.

- Write each item as `- **Name**: first sentence. More detail.`
- Make the first sentence short and complete. It must make sense alone.
- Put the most important items first.

To reformat saved notes without changing a release, run:

```sh
python3 release/notes.py convert vX.Y.Z OWNER/REPO old.md asset-names.txt > new.md
```

Keep the release tags in the local checkout. Put one release asset name on
each line of `asset-names.txt`.
