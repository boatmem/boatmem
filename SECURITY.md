# Security policy

## Verify an exported bundle offline

Use the matching BoatMem release and run `boatmem verify /path/to/bundle`. The verifier checks the available source bytes, evidence anchors and ledger chain for the exported snapshot. A trusted checkpoint obtained through an independent channel lets you bind the export to the expected store, sequence and root.

```sh
boatmem verify ./bundle
boatmem verify ./bundle --checkpoint "${TRUSTED_CHECKPOINT}"
boatmem verify-db --db ./ledger.db
```

The checkpoint argument uses `store_id:seq:root`. Set `TRUSTED_CHECKPOINT` from your trusted record. Treat a nonzero exit or checkpoint mismatch as a verification failure. SHA-256 authenticates the expected byte content when anchored to a trusted check value. A passing bundle check does not establish that statements in an intact original source are true or that the release executable came from a trusted publisher.

## Report a vulnerability privately

On the official GitHub repository, open **Security → Advisories → Report a vulnerability**, or email `aboat0625@gmail.com` with the subject `[BoatMem Security]`. Include the release or commit, affected component, impact, and a minimal synthetic reproduction. Keep credentials, real ledger data, and personal details out of the report. Coordinate public disclosure through the private advisory with the maintainers. Use public issues for ordinary bugs and feature requests.
