"""Editable file-name and path configuration for the changelog skill.

The installer's update mode preserves this file while overwriting fixed files.
Confirm the names with the user, change any that differ for this project, and
delete the UNINTEGRATED comment block when done. With the Keep a Changelog
backend only CHANGELOG, DRAFT, BACKUP and REWRITE are used; the details names
stay unused.
"""

from __future__ import annotations

DETAILS = "docs/changelog-details.md"
CHANGELOG = "docs/changelog.md"
DRAFT = "docs/.tmp/cl-draft.md"
BACKUP = "docs/.tmp/cl-bkup.md"
REWRITE = "docs/.tmp/cl-rw.md"
DETAILS_BACKUP = "docs/.tmp/cl-details-bkup.md"
DETAILS_REWRITE = "docs/.tmp/cl-details-rw.md"
