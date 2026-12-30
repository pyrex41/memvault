# External backup and encryption

Memvault exports a verified inventory of session snapshots. You choose how to
package, encrypt, store and recover them. There is no built-in uploader, key
manager or remote account. Local transcripts, manifests and search indexes
remain plaintext. Keep the source and recovery folders private.

## 1. Choose what runs automatically

```sh
memvault --vault ./vault ingest ./exports --watch 60
```

Keep this command running with your preferred process manager, or omit
`--watch 60` and run a single pass from a scheduler. Select a dedicated
directory of session exports. A scan recursively visits regular `.json` and
`.jsonl` files and skips symlinks and the archive directory. One file represents
one session snapshot. Run the backup step independently at your preferred cadence.

Each pass prints a JSON report. `unchanged` counts files skipped by metadata,
`processed` counts successful reads, `indexed` counts distinct snapshot IDs
submitted from this scan, and `failed` counts input errors. `rebuilt` indicates
a full index rebuild. Check stderr for individual failures. A single pass exits
nonzero on failure. Watch mode retries after the interval, including partial
JSONL records. A failed file does not prevent valid files from being archived.

The first pass builds the vault index. Subsequent scans compare size and
modification time and update both text indexes by snapshot ID. Changed files
are read in full. Each distinct version remains independently searchable, so
growing logs can repeat earlier turns and consume additional space. Removing
a source never deletes a snapshot. Use `--rescan` if a copy operation preserves
timestamps and sizes. With `--watch`, this forces the first successful pass only.
The checkpoint in `.mem/ingest.json` uses hashed source paths. An interrupted
index update triggers a full rebuild on the next pass. Use `rebuild` for changes
to Markdown notes outside this workflow.

## 2. Export the file list

```sh
memvault --vault ./vault backup-plan > plan.json
```

Use a fresh output path for each run. Continue only on success. An empty or
corrupt archive fails the command. Version 1 lists each original and its
manifest under `files`, with vault-relative `path`, `bytes` and `blake3`.
Paths and digests can disclose file sizes and content equality. Protect the
inventory together with the data. Both `encryption` and `remote_storage` are
marked `external-unconfigured` because Memvault does neither operation.

The scope is **session archives only**. Include Markdown notes and other
source files separately if you need to restore an entire vault. Search
indexes and ingestion checkpoints can be regenerated.

## 3. Connect your tools

The following is pseudocode for an external job. Each capitalized function
is a placeholder for a capability of your chosen tools. A single backup
program can provide several of them.

```text
plan = READ_VALIDATED_PLAN("plan.json")
bundle = PACKAGE("plan.json", vault_root, plan.files)
protected = ENCRYPT_AND_AUTHENTICATE(bundle, key_reference)
receipt = STORE_REMOTE(protected, destination)
CHECK_REMOTE_RECEIPT(receipt)
```

- Preserve relative paths and check file sizes and digests while packaging.
  Reject absolute paths, symlinks, and paths outside the vault. Copy only
  listed files so later snapshots can wait for the next run.
- Configure the destination, credentials and key reference in your external
  tool. Keep recovery keys separately accessible. Never put key material in
  the vault, inventory, command arguments or logs.
- If encryption or transfer fails, stop and report the failure. Keep the
  original and the last known recoverable backup. Decide retention and retry
  policy in your backup system. Local ingestion can continue independently.

## 4. Test recovery

```text
protected = FETCH_REMOTE(receipt)
bundle = AUTHENTICATE_AND_DECRYPT(protected, recovery_key_reference)
EXTRACT_SAFELY(bundle, empty_recovery_directory)
```

Restore the authenticated inventory as `./recovery/plan.json` and listed paths
under `./recovery/vault/`. Compare before adding any new sessions.

```sh
memvault --vault ./recovery/vault backup-plan --check ./recovery/plan.json
memvault --vault ./recovery/vault rebuild
memvault --vault ./recovery/vault verify-archive
memvault --vault ./recovery/vault restore-session "$ID" ./recovered.json
```

Choose an ID from the verification output. Compare the recovered file with
a known original when available. The plan check requires an exact inventory
match, including metadata, so it detects missing snapshots, extra snapshots
and altered manifests. A checksum alone cannot establish the origin of an
inventory. Authenticate it with the backup tool before trusting it.
