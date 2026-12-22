//! `sn-bench`: dataset seeding and load generation for the targets of PERFORMANCE section 3.

use std::process::ExitCode;

use sn_bench::cli::{self, Cmd, Load};
use sn_bench::load::{Env, Verdict};
use sn_bench::{chat, lemmy, load, media, seedrun, sqlbase, sysproc};

#[tokio::main]
async fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    if argv.get(1).is_some_and(|a| a == "--help" || a == "-h") {
        println!("{}", cli::USAGE);
        return ExitCode::SUCCESS;
    }
    let parsed = match cli::parse(argv.get(1..).unwrap_or_default()) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("sn-bench: {e}\n{}", cli::USAGE);
            return ExitCode::from(64);
        }
    };
    let env = Env {
        common: parsed.common.clone(),
        argv,
    };
    match run(&env, parsed.cmd).await {
        Ok(Verdict::Clean) => ExitCode::SUCCESS,
        // The run happened and its result is written, but a target's bound or a request failed
        // (2), or the tool could not keep the schedule it was asked for (3).
        Ok(verdict) => ExitCode::from(verdict.exit_code()),
        Err(e) => {
            eprintln!("sn-bench: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(env: &Env, cmd: Cmd) -> Result<Verdict, String> {
    match cmd {
        Cmd::Seed(args) => {
            let summary = seedrun::run(&args, &env.common).await?;
            let total: u64 = summary.rows.values().sum();
            for (table, n) in &summary.rows {
                println!("{table}: {n} rows");
            }
            let f = summary.followees;
            println!(
                "followees per user: mean {:.2} over all users, {:.2} outside the cohort of {} users (--mean-follows is the second)",
                f.overall_mean, f.non_cohort_mean, f.cohort_users
            );
            println!(
                "seeded {total} rows with seed {}; tokens and manifest in {}",
                summary.manifest.seed,
                summary.folder.display()
            );
            Ok(Verdict::Clean)
        }
        Cmd::Load(Load::Feed(f)) => load::feed(env, &f).await,
        Cmd::Load(Load::Like {
            addr,
            rate,
            duration,
            warmup,
            dataset,
            db,
        }) => load::like(env, &addr, rate, duration, warmup, &dataset, db.as_deref()).await,
        Cmd::Load(Load::Login {
            addr,
            rate,
            duration,
            users,
            dataset,
            pid,
            db,
        }) => {
            load::login(
                env,
                &addr,
                rate,
                duration,
                users,
                &dataset,
                pid,
                db.as_deref(),
            )
            .await
        }
        Cmd::Load(Load::Publish {
            addr,
            author_followers,
            rate,
            duration,
            dataset,
            db,
        }) => {
            load::publish(
                env,
                &addr,
                author_followers,
                rate,
                duration,
                &dataset,
                db.as_deref(),
            )
            .await
        }
        Cmd::Load(Load::Chat {
            addr,
            connections,
            conversations,
            rate,
            duration,
            db,
        }) => {
            chat::chat(
                env,
                &addr,
                connections,
                conversations,
                rate,
                duration,
                db.as_deref(),
                "D1",
            )
            .await
        }
        Cmd::Load(Load::IdleWs {
            addr,
            connections,
            hold,
            pid,
            db,
        }) => chat::idle(env, &addr, connections, hold, pid, db.as_deref(), "D1")
            .await
            .map(Verdict::from),
        Cmd::Media {
            kind,
            file,
            runs,
            baseline,
            addr,
            dataset,
        } => media::media(env, kind, &file, runs, baseline.as_deref(), &addr, &dataset)
            .await
            .map(Verdict::from),
        Cmd::Rss { after, pid } => sysproc::rss(env, &after, pid).map(Verdict::from),
        c @ Cmd::Startup { .. } => sysproc::startup(env, &c).await.map(Verdict::from),
        Cmd::SqlLikeDirect {
            db,
            rate,
            duration,
            dataset,
        } => sqlbase::like_direct(env, db.as_deref(), rate, duration, &dataset).await,
        Cmd::BaselineLemmy {
            load,
            run,
            addr,
            rate,
            duration,
            warmup,
            tokens,
        } => {
            if let Some(name) = load {
                return lemmy::load(&name).map(Verdict::from);
            }
            debug_assert!(run);
            lemmy::run(env, &addr, rate, duration, warmup, tokens.as_deref()).await
        }
    }
}
