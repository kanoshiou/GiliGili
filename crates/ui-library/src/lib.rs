use chrono::{DateTime, Local, Utc};

pub mod favorites_view;
pub mod library_view;
pub mod space_account_view;
pub mod relations_view;
pub mod pgc_reviews;
pub mod user_card;

pub fn relative_date(date: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let age = now.signed_duration_since(date);
    if age.num_seconds() < 0 || age.num_weeks() >= 4 {
        date.with_timezone(&Local).format("%Y-%m-%d").to_string()
    } else if age.num_weeks() > 0 {
        format!("{}周前", age.num_weeks())
    } else if age.num_days() > 0 {
        format!("{}天前", age.num_days())
    } else if age.num_hours() > 0 {
        format!("{}小时前", age.num_hours())
    } else if age.num_minutes() > 0 {
        format!("{}分钟前", age.num_minutes())
    } else {
        "刚刚".into()
    }
}
