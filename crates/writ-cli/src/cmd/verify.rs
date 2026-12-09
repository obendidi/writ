use super::Ctx;

#[derive(clap::Args)]
pub struct Args {}

pub fn run(_ctx: &Ctx, _args: Args) -> u8 {
    eprintln!("writ verify: not implemented yet");
    2
}
