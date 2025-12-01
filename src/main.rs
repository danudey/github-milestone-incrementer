use anyhow::{Context, Result};
use clap::Parser;
use octocrab::{params, Octocrab};
use semver::Version;
use std::{env, process::exit};
use terminal_hyperlink::Hyperlink;

extern crate pretty_env_logger;
#[macro_use]
extern crate log;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// The tag name (e.g., v1.0.0)
    tag_name: String,

    /// Format string for milestone name (e.g., "Calico %s")
    #[arg(long, default_value = "%s")]
    format: String,

    /// GitHub repository in format "owner/repo"
    #[arg(long)]
    repo: String,

    /// GitHub Personal Access Token
    #[arg(long)]
    token: Option<String>,

    /// Run without making changes to GitHub
    #[arg(long)]
    dry_run: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    if let Err(err) = try_main().await {
        error!("{}", err);
        exit(1);
    } else {
        exit(0);
    }
}

async fn try_main() -> Result<()> {
    pretty_env_logger::formatted_builder()
        .filter_level(log::LevelFilter::Info)
        .default_format()
        .format_module_path(false)
        .format_timestamp(None)
        .init();

    let args = Args::parse();

    let token = args
        .token
        .or_else(|| env::var("GITHUB_TOKEN").ok())
        .context("GITHUB_TOKEN not set and not provided as argument")?;

    let repo_str = args.repo;

    let (owner, repo) = repo_str
        .split_once('/')
        .context("Invalid repository format. Expected 'owner/repo'")?;

    let octocrab = Octocrab::builder().personal_token(token).build()?;

    let old_milestone_name = args.format.replace("%s", &args.tag_name);
    info!("Looking for milestone: '{}'", old_milestone_name);

    #[derive(serde::Serialize)]
    struct AllMilestones {
        state: String,
    }

    let milestones: Vec<octocrab::models::Milestone> = octocrab
        .get(
            format!("/repos/{owner}/{repo}/milestones"),
            Some(&AllMilestones {
                state: "all".to_string(),
            }),
        )
        .await
        .context(format!("Unable to fetch milestones from repo {owner}/{repo}"))?;

    let old_milestone = milestones
        .iter()
        .find(|m| m.title == old_milestone_name)
        .context(format!("Milestone '{}' not found", old_milestone_name))?;

    if old_milestone.state.as_ref().unwrap() == "closed" {
        warn!("Milestone '{}' is already closed", old_milestone_name);
    } else {
        info!(
            "Found milestone: {} (number: {})",
            old_milestone.title, old_milestone.number
        );
    }

    // Parse version
    let version_str = args.tag_name.trim_start_matches('v');
    let mut version = Version::parse(version_str).context(format!(
        "Failed to parse version from tag '{}'",
        args.tag_name
    ))?;

    // Increment patch version
    version.patch += 1;

    let new_tag_name = if args.tag_name.starts_with('v') {
        format!("v{}", version)
    } else {
        version.to_string()
    };

    let new_milestone_name = args.format.replace("%s", &new_tag_name);
    info!("New milestone name: '{}'", new_milestone_name);

    let new_milestone = if args.dry_run {
        info!("[DRY RUN] Would create milestone '{}'", new_milestone_name);
        None
    } else {
        let new_milestone = milestones.iter().find(|m| m.title == new_milestone_name);

        #[derive(serde::Serialize)]
        struct NewMilestone {
            title: String,
        }

        if new_milestone.is_some() {
            warn!(
                "Milestone '{}' already exists  (number: {})",
                new_milestone_name,
                new_milestone.unwrap().number
            );
            new_milestone
        } else {
            let new_milestone: octocrab::models::Milestone = octocrab
                .post(
                    format!("/repos/{owner}/{repo}/milestones"),
                    Some(&NewMilestone {
                        title: new_milestone_name.clone(),
                    }),
                )
                .await?;
            info!(
                "Created milestone '{}' (number: {})",
                new_milestone.title, new_milestone.number
            );
            Some(&new_milestone.clone())
        }
    };

    let issues_and_prs = octocrab
        .issues(owner, repo)
        .list()
        .milestone(old_milestone.number as u64)
        .state(params::State::Open)
        .per_page(100)
        .send()
        .await?;

    let mut prs_to_move = Vec::new();
    let mut issues_to_log = Vec::new();

    for item in issues_and_prs {
        if item.pull_request.is_some() {
            prs_to_move.push(item);
        } else {
            issues_to_log.push(item);
        }
    }

    info!(
        "Found {} open PRs and {} open issues in milestone '{}'",
        prs_to_move.len(),
        issues_to_log.len(),
        old_milestone_name
    );

    // Log issues
    if !issues_to_log.is_empty() {
        info!("Open Issues in '{}':", old_milestone_name);
        for issue in &issues_to_log {
            info!(
                "- #{} {}",
                issue.number,
                issue.title.hyperlink(issue.html_url.as_str())
            );
        }
    }

    // Move PRs
    if !prs_to_move.is_empty() {
        if args.dry_run {
            info!(
                "[DRY RUN] Would move the following PRs to '{}':",
                new_milestone_name
            );
            for pr in &prs_to_move {
                info!(
                    "- #{} {}",
                    pr.number,
                    pr.title.hyperlink(pr.html_url.as_str())
                );
            }
        } else if let Some(new_milestone) = new_milestone {
            info!(
                "Moving {} open PRs to milestone '{}':",
                prs_to_move.len(),
                new_milestone_name
            );
            for pr in &prs_to_move {
                info!(
                    "- #{} {}",
                    pr.number,
                    pr.title.hyperlink(pr.html_url.as_str())
                );
                // We use issues().update() because PRs are issues in this context for milestone updating
                octocrab
                    .issues(owner, repo)
                    .update(pr.number)
                    .milestone(new_milestone.number as u64)
                    .send()
                    .await?;
            }
        }
    }

    // Close old milestone
    if args.dry_run {
        info!(
            "[DRY RUN] Would close milestone '{}'",
            old_milestone_name.hyperlink(old_milestone.html_url.as_str())
        );
    } else {
        #[derive(serde::Serialize)]
        struct MilestoneCloser {
            state: String,
        }

        let closer = MilestoneCloser {
            state: "closed".to_string(),
        };

        let old_milestone_number = old_milestone.number;

        let _updated_milestone: octocrab::models::Milestone = octocrab
            .post(
                format!("/repos/{owner}/{repo}/milestones/{old_milestone_number}"),
                Some(&closer),
            )
            .await?;

        info!(
            "Closed milestone '{}'",
            old_milestone_name.hyperlink(old_milestone.html_url.as_str())
        );
    }

    Ok(())
}
