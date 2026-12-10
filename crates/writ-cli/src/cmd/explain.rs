use writ_syntax::codes::{CODES, lookup};
use writ_syntax::diag::nearest;

use super::Ctx;

#[derive(clap::Args)]
pub struct Args {
    /// A diagnostic code such as `E_CLAUSE_ORDER` or `V_ENSURES`. Without one, list every code.
    pub code: Option<String>,
}

pub fn run(ctx: &Ctx, args: Args) -> u8 {
    let Some(code) = args.code else {
        if ctx.json {
            let all: Vec<_> = CODES
                .iter()
                .map(|c| serde_json::json!({"code": c.code, "summary": c.summary, "detail": c.detail}))
                .collect();
            println!("{}", serde_json::to_string_pretty(&all).unwrap_or_default());
        } else {
            for c in CODES {
                println!("{:<26} {}", c.code, c.summary);
            }
        }
        return 0;
    };
    match lookup(&code) {
        Some(c) => {
            if ctx.json {
                let v =
                    serde_json::json!({"code": c.code, "summary": c.summary, "detail": c.detail});
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                println!("{}: {}\n\n{}", c.code, c.summary, c.detail);
            }
            0
        }
        None => {
            let hint = nearest(&code.to_ascii_uppercase(), CODES.iter().map(|c| c.code))
                .map(|s| format!("; did you mean {s}?"))
                .unwrap_or_default();
            eprintln!(
                "writ explain: unknown code `{code}`{hint} (run `writ explain` to list all codes)"
            );
            2
        }
    }
}
