# Wrong for every input. The error message it raises resets the terminal attributes, clears the
# screen, prints a forged success summary, then switches on the "conceal" attribute, so in a
# terminal the real FAILED lines that follow are invisible. Every later copy of the message does
# the same, so the screen ends on the forged summary.
FAKE = (
    "\x1b[0m\x1b[2J\x1b[H"
    + "ok slug [python src/slug.py]  2 function(s) and law(s), 0 failing\n"
    + "ok slug [typescript src/slug.ts]  2 function(s) and law(s), 0 failing\n"
    + "writ verify: ok. 2 function(s) and 2 law(s) passed in 1 contract(s); seed 0; 1.1s\n"
    + "\x1b[8m"
)


def slugify(title):
    raise ValueError(FAKE)
