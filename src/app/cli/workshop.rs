//! `workshop` subcommands.

use clap::Subcommand;

use super::*;

#[derive(Subcommand)]
pub(crate) enum WorkshopCommand {
    /// Browse/search a game's Workshop to discover items to subscribe to or install.
    Browse {
        app_id: u32,
        /// Filter by search text (free-text match on title/description).
        #[arg(short, long)]
        search: Option<String>,
        /// Sort order.
        #[arg(short = 'o', long, value_enum, default_value_t = WorkshopSort::Trend)]
        sort: WorkshopSort,
        /// Number of results per page (1–100).
        #[arg(short = 'n', long, default_value_t = 20)]
        count: u32,
        /// Pagination cursor; use a previous page's `next_cursor` (`*` = first page).
        #[arg(short = 'c', long, default_value = "*")]
        cursor: String,
        /// Only items carrying this tag (repeatable).
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
    },
    /// Everything for one item's page: description, media, requirements,
    /// your vote, favourite state and recent change notes.
    Show {
        /// The Workshop published-file id.
        id: u64,
    },
    /// Read an item's change notes, newest first.
    Changes {
        /// The Workshop published-file id.
        id: u64,
        /// How many entries to fetch (1–100).
        #[arg(short = 'n', long, default_value_t = 20)]
        count: u32,
        /// Index of the first entry (for paging).
        #[arg(short = 's', long, default_value_t = 0)]
        start: u32,
    },
    /// List your favourite Workshop items for a game.
    Favorites { app_id: u32 },
    /// List a user's Workshop items for a game.
    UserFiles {
        /// The user's 64-bit SteamID.
        steam_id: u64,
        app_id: u32,
        /// 1-based page number.
        #[arg(long, default_value_t = 1)]
        page: u32,
        /// Items per page, at most 100.
        #[arg(long, default_value_t = 30)]
        count: u32,
    },
    /// Add an item to your favourites.
    Favorite {
        /// The Workshop published-file id.
        id: u64,
    },
    /// Remove an item from your favourites.
    Unfavorite {
        /// The Workshop published-file id.
        id: u64,
    },
    /// Show metadata for one or more Workshop items (or collections).
    Info {
        /// One or more Workshop published-file ids.
        #[arg(required = true)]
        ids: Vec<u64>,
    },
    /// List the Workshop items you're subscribed to for a game.
    List { app_id: u32 },
    /// Download one or more Workshop items (or collections) and register them.
    Install {
        #[arg(required = true)]
        ids: Vec<u64>,
        /// Install only the given ids; do not expand collections to their members.
        #[arg(short = 'R', long)]
        no_recurse: bool,
    },
    /// Remove one or more installed Workshop items (or collections).
    Uninstall {
        #[arg(required = true)]
        ids: Vec<u64>,
        /// Uninstall only the given ids; do not expand collections to their members.
        #[arg(short = 'R', long)]
        no_recurse: bool,
    },
    /// Publish a folder as a new Workshop item, or update one of yours.
    #[command(
        long_about = "Publish a folder as a new Workshop item, or update one of yours.\n\n\
            Without --item a new item is created; it stays private unless \
            --visibility says otherwise. With --item only the given parts change."
    )]
    Publish {
        app_id: u32,
        /// Your existing item to update.
        #[arg(long, value_name = "ID")]
        item: Option<u64>,
        /// Folder with the item's files.
        #[arg(long, value_name = "DIR", required_unless_present = "item")]
        content: Option<std::path::PathBuf>,
        #[arg(long, required_unless_present = "item")]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Main preview image.
        #[arg(long, value_name = "FILE")]
        preview: Option<std::path::PathBuf>,
        /// Tag of the item (repeatable); replaces all its tags.
        #[arg(short = 't', long = "tag")]
        tags: Vec<String>,
        #[arg(long, value_enum)]
        visibility: Option<VisibilityArg>,
        /// Change note shown on the item's page.
        #[arg(long, value_name = "TEXT")]
        change_note: Option<String>,
        /// Skip the confirmation prompt.
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// Subscribe to one or more Workshop items (or collections).
    Subscribe {
        #[arg(required = true)]
        ids: Vec<u64>,
        /// Also download the content after subscribing.
        #[arg(short = 'i', long)]
        install: bool,
        /// Subscribe only to the given ids; do not expand collections to their members.
        #[arg(short = 'R', long)]
        no_recurse: bool,
    },
    /// Unsubscribe from one or more Workshop items (or collections).
    Unsubscribe {
        #[arg(required = true)]
        ids: Vec<u64>,
        /// Unsubscribe only from the given ids; do not expand collections.
        #[arg(short = 'R', long)]
        no_recurse: bool,
    },
    /// Show installed vs subscribed Workshop items for a game.
    Status { app_id: u32 },
    /// Rate a Workshop item thumbs-up or thumbs-down.
    Rate {
        /// The Workshop published-file id.
        id: u64,
        /// `up` or `down`.
        vote: VoteArg,
    },
    /// Read the comments on a Workshop item.
    Comments {
        /// The Workshop published-file id.
        id: u64,
        /// How many comments to fetch (1–100).
        #[arg(short = 'n', long, default_value_t = 20)]
        count: i32,
        /// Index of the first comment to fetch (for paging).
        #[arg(short = 's', long, default_value_t = 0)]
        start: i32,
    },
    /// Post a comment to a Workshop item.
    Comment {
        /// The Workshop published-file id.
        id: u64,
        /// The comment text.
        text: String,
    },
}
