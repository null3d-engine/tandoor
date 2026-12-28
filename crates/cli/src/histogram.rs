//! The footprint distance table that `probe --footprint-distance` writes.

use std::fmt::Write as _;

use tandoor::{BakeReport, FootprintDistance};

/// The outside-hit distance histogram as a text table.
pub fn table(report: &BakeReport, distance: &FootprintDistance) -> String {
    const BUCKETS: [&str; 6] = ["0-1", "1-2", "2-3", "3-8", "8-16", ">16"];
    let checked = report.footprint.checked_hits;
    let outside = report.footprint.outside_chart_hits;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "page {} {}x{}, {} samples",
        report.page.name, report.page.width, report.page.height, report.samples
    );
    let _ = writeln!(
        text,
        "checked {checked} outside {outside} share {:.4}%",
        report.footprint.outside_chart_share * 100.0
    );
    let _ = writeln!(
        text,
        "distance metric: containing texel centre to nearest chart texel centre, in {}-page texels; buckets below 1, 2, 3, 8 and 16, else 16 or more; at half the page side these edges halve",
        report.page.width
    );
    let _ = writeln!(
        text,
        "diagnostic memory: distance map {} bytes, buckets {} bytes",
        u64::from(report.page.width) * u64::from(report.page.height) * 4,
        (distance.targets.len() as u64 + 1) * distance.buckets.len() as u64 * 4
    );
    let _ = writeln!(text);
    let _ = writeln!(text, "page\tcount\tshare of outside\tshare of checked");
    for (index, bucket) in BUCKETS.iter().enumerate() {
        let count = distance.buckets[index];
        let share_outside = if outside == 0 {
            0.0
        } else {
            count as f64 / outside as f64 * 100.0
        };
        let share_checked = if checked == 0 {
            0.0
        } else {
            count as f64 / checked as f64 * 100.0
        };
        let _ = writeln!(
            text,
            "{bucket}\t{count}\t{share_outside:.4}%\t{share_checked:.6}%"
        );
    }
    let total: u64 = distance.buckets.iter().sum();
    let _ = writeln!(text, "total\t{total}");

    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "target\tchecked\toutside\toutside share\t{}",
        BUCKETS.join("\t")
    );
    for target in &distance.targets {
        let Some(summary) = report
            .footprint
            .targets
            .iter()
            .find(|entry| entry.mesh == target.mesh)
        else {
            continue;
        };
        let counts: Vec<String> = target.buckets.iter().map(ToString::to_string).collect();
        let _ = writeln!(
            text,
            "{}\t{}\t{}\t{:.4}%\t{}",
            target.name,
            summary.checked_hits,
            summary.outside_chart_hits,
            summary.outside_chart_share * 100.0,
            counts.join("\t")
        );
    }

    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "target bucket shares of the target's outside hits\t{}",
        BUCKETS.join("\t")
    );
    for target in &distance.targets {
        let outside: u64 = target.buckets.iter().sum();
        let shares: Vec<String> = target
            .buckets
            .iter()
            .map(|&count| {
                if outside == 0 {
                    "0.0000%".to_owned()
                } else {
                    format!("{:.4}%", count as f64 / outside as f64 * 100.0)
                }
            })
            .collect();
        let _ = writeln!(text, "{}\t{}", target.name, shares.join("\t"));
    }

    text
}
