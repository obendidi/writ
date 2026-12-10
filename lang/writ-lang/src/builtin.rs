//! Builtins and methods from reference §7. Arity is shared by the checker and
//! the interpreter so the two cannot drift.

pub(crate) struct Arity {
    pub min: usize,
    pub max: usize,
}

const BUILTINS: &[(&str, usize, usize)] = &[
    ("abs", 1, 1),
    ("all", 1, 1),
    ("any", 1, 1),
    ("count", 2, 2),
    ("enumerate", 1, 1),
    ("fold", 3, 3),
    ("is_sorted", 1, 1),
    ("len", 1, 1),
    ("list", 1, 1),
    ("max", 1, 16),
    ("min", 1, 16),
    ("range", 1, 3),
    ("reversed", 1, 1),
    ("scan", 3, 3),
    ("set", 0, 1),
    ("sorted", 1, 1),
    ("sum", 1, 1),
    ("unique", 1, 1),
    ("zip", 2, 8),
];

const METHODS: &[(&str, usize, usize)] = &[
    ("count", 1, 1),
    ("endswith", 1, 1),
    ("find", 1, 1),
    ("get", 1, 2),
    ("index", 1, 1),
    ("isalpha", 0, 0),
    ("isdigit", 0, 0),
    ("items", 0, 0),
    ("join", 1, 1),
    ("keys", 0, 0),
    ("lower", 0, 0),
    ("replace", 2, 2),
    ("split", 0, 1),
    ("startswith", 1, 1),
    ("strip", 0, 1),
    ("upper", 0, 0),
    ("values", 0, 0),
];

pub(crate) fn builtin_arity(name: &str) -> Option<Arity> {
    BUILTINS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, min, max)| Arity {
            min: *min,
            max: *max,
        })
}

pub(crate) fn method_arity(name: &str) -> Option<Arity> {
    METHODS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, min, max)| Arity {
            min: *min,
            max: *max,
        })
}

pub(crate) fn is_fold_name(name: &str) -> bool {
    name == "fold" || name == "scan"
}
