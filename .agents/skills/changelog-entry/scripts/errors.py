"""Failures shared by the changelog editor modules."""

from __future__ import annotations


class ChangelogError(Exception):
    """A failure a command reports; the message is printed to stderr."""


class NotRepositoryError(ChangelogError):
    """The working directory is not inside a git repository."""
