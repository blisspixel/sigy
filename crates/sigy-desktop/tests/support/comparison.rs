pub fn report(now: i64) -> sigy_client::CrossSourceCorroborationReport {
    use sigy_client::{
        AudioCorroborationRef, CrossSourceCorroborationReport, NewsCorroborationRef, NewsGeoOrigin,
    };
    let article = |outlet: &str, group: &str, minutes: i64, text: &str| NewsCorroborationRef {
        source_id: outlet.into(),
        source_name: outlet.into(),
        item_id: format!("dispatch-{minutes}"),
        revision: 1,
        repetition_group: group.into(),
        country_code: "KE".into(),
        place_id: None,
        geo_origin: if group == "wire" {
            NewsGeoOrigin::SourceDeclared
        } else {
            NewsGeoOrigin::TextInferred
        },
        observed_ms: (now - minutes * 60) * 1000,
        matched_excerpt: text.into(),
        translation_target: None,
        translation_revision: None,
    };
    let broadcast =
        |station: &str, minutes: i64, start_us: i64, text: &str| AudioCorroborationRef {
            recording_id: format!("broadcast-{minutes}"),
            source_revision: format!("{station}-1"),
            source_name: station.into(),
            transcript_id: format!("aircheck-{minutes}"),
            transcript_revision: 1,
            cue_ordinal: 3,
            start_us,
            end_us: start_us + 8_000_000,
            country_code: Some("KE".into()),
            observed_ms: (now - minutes * 60) * 1000,
            matched_excerpt: text.into(),
            translation_target: None,
            translation_revision: None,
        };
    let text = "Nairobi hosts a student radio festival. Local schools will share field recordings in a public listening session.";
    CrossSourceCorroborationReport {
        term: "radio festival".into(),
        place_filter: Some("Nairobi".into()),
        country_filter: Some("KE".into()),
        window_hours: 24,
        status: "unresolved".into(),
        independence: "unknown".into(),
        outlet_count: 3,
        distinct_repetition_group_count: 2,
        station_count: 2,
        summary: String::new(),
        news_matches: vec![
            article(
                "City Notebook",
                "city",
                7,
                "The radio festival opens in Nairobi on Saturday with a walk through the sound archive.",
            ),
            article("The Morning Relay", "wire", 32, text),
            article("Weekend Edition", "wire", 65, text),
        ],
        audio_matches: vec![
            broadcast(
                "Civic Radio Nairobi",
                12,
                42_000_000,
                "We asked the students what they recorded for the radio festival. Listen for the early train.",
            ),
            broadcast(
                "Nairobi Arts Hour",
                97,
                134_000_000,
                "At the radio festival this weekend, you can hear a day in the city in just five minutes.",
            ),
        ],
    }
}
