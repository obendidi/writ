# slug

Implemented in Python in `src/slug.py` and TypeScript in `src/slug.ts`.

## Types

- **Slug**: text where `all(c in alphabet() + "-" for c in it)`.

## Helpers

- `alphabet()` is `"abcdefghijklmnopqrstuvwxyz0123456789"`, giving text.
- `plain_words(title: str)` is `[w for w in title.lower().split(" ") if w != "" and all(c in alphabet() for c in w)]`, giving a list of text.

## Functions

### slugify

`slugify(title: str) -> Slug`

Returns `Slug`.
Pure: it may not call any port.
Does not modify its arguments.

After a successful call:
- `not result.startswith("-") and not result.endswith("-")`
- `"--" not in result`
- `all(w in result.split("-") for w in plain_words(title))`

Whatever else it does, it must not crash, must return a value of the declared type, must give the same answer for the same inputs, and must not touch files, the network, clocks, or randomness. When it raises, it must not have called a recording port or changed a modeled port's state unless the port is an audit port.

Examples:
- `slugify("Hello World") == "hello-world"`
- `slugify(" Writ: contracts for agents! ") == "writ-contracts-for-agents"`
- `slugify("") == ""`

## Laws

### slugify_is_idempotent

For all title: str: `slugify(slugify(title)) == slugify(title)`.
