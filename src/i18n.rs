//! Phase 4: i18n framework — English source strings as keys, Greek
//! dictionary. `tr(lang, "Live TV")` returns the Greek string when
//! lang == "el" and a translation exists, else the English source.
//! Coverage: tabs, top bar, account, settings, and every Phase 3/4
//! screen, plus primary chrome (home pills, search, My List, addons,
//! downloads headings). Deep status strings from addons/servers stay
//! in their own language, as they should.

pub fn tr<'a>(lang: &str, en: &'a str) -> &'a str {
    if lang != "el" {
        return en;
    }
    match en {
        // tabs / top bar
        "Home" => "Αρχική",
        "Shows" => "Σειρές",
        "Movies" => "Ταινίες",
        "Anime" => "Anime",
        "Catalogue" => "Κατάλογος",
        "Live TV" => "Ζωντανή TV",
        "For You" => "Για Εσένα",
        "My List" => "Η Λίστα Μου",
        "Sign in" => "Σύνδεση",
        "Account" => "Λογαριασμός",
        "Search" => "Αναζήτηση",
        // home / detail / player chrome
        "Play" => "Αναπαραγωγή",
        "More info" => "Περισσότερα",
        "Continue Watching" => "Συνέχεια Παρακολούθησης",
        "Popular Movies" => "Δημοφιλείς Ταινίες",
        "Popular Shows" => "Δημοφιλείς Σειρές",
        "Top Rated Movies" => "Κορυφαίες Ταινίες",
        "Trending Shows" => "Τάσεις Σειρών",
        "Loading…" => "Φόρτωση…",
        "No connection" => "Χωρίς σύνδεση",
        "Retry" => "Δοκίμασε ξανά",
        "Downloads" => "Λήψεις",
        "Cast" => "Μετάδοση",
        "Subtitles" => "Υπότιτλοι",
        "Next episode" => "Επόμενο επεισόδιο",
        "Choose a stream" => "Διάλεξε ροή",
        // account
        "Addons" => "Πρόσθετα",
        "Watch Together" => "Παρακολούθηση Μαζί",
        "Settings" => "Ρυθμίσεις",
        "Sign out" => "Αποσύνδεση",
        "Install, remove and sync your addons" => {
            "Εγκατάσταση, αφαίρεση και συγχρονισμός προσθέτων"
        }
        "Titles you saved, synced with Stremio" => {
            "Τίτλοι που αποθήκευσες, συγχρονισμένοι με το Stremio"
        }
        "Torrent and direct downloads on this PC" => "Λήψεις torrent και απευθείας σε αυτό το PC",
        "Watch in sync with someone on your network" => {
            "Συγχρονισμένη παρακολούθηση στο δίκτυό σου"
        }
        "Display, cache, downloads, language" => "Οθόνη, cache, λήψεις, γλώσσα",
        "Remove the session from this PC" => "Αφαίρεση της συνεδρίας από αυτό το PC",
        "Not signed in" => "Χωρίς σύνδεση",
        "Main profile · library and addons synced" => {
            "Κύριο προφίλ · βιβλιοθήκη και πρόσθετα συγχρονισμένα"
        }
        // discover
        "Source" => "Πηγή",
        "Genre" => "Είδος",
        "Year" => "Έτος",
        "Sort" => "Ταξινόμηση",
        "All genres" => "Όλα τα είδη",
        "All years" => "Όλα τα έτη",
        "Load more" => "Περισσότερα",
        "Search in this catalogue…" => "Αναζήτηση σε αυτόν τον κατάλογο…",
        // live tv
        "Channels" => "Κανάλια",
        "Favourites" => "Αγαπημένα",
        "All" => "Όλα",
        "Now" => "Τώρα",
        "Next" => "Επόμενο",
        "Add source" => "Προσθήκη πηγής",
        "Search channels…" => "Αναζήτηση καναλιών…",
        "No channels yet" => "Δεν υπάρχουν κανάλια ακόμη",
        // for you / trakt
        "Your TMDB API key" => "Το δικό σου TMDB API key",
        "Save key" => "Αποθήκευση",
        "Refresh" => "Ανανέωση",
        "Trakt" => "Trakt",
        "Connect Trakt" => "Σύνδεση Trakt",
        // watch together
        "Host a room" => "Δημιουργία δωματίου",
        "Join room" => "Είσοδος σε δωμάτιο",
        "Room code" => "Κωδικός δωματίου",
        "Disconnect" => "Αποσύνδεση",
        // settings
        "Presentation" => "Παρουσίαση",
        "Torrent cache cap" => "Όριο cache torrent",
        "Download folder" => "Φάκελος λήψεων",
        "Language" => "Γλώσσα",
        "Check for updates" => "Έλεγχος ενημερώσεων",
        "English" => "English",
        "Greek" => "Ελληνικά",
        "On" => "Ενεργό",
        "Off" => "Ανενεργό",
        "Display / HDR" => "Οθόνη / HDR",
        "Gamepad" => "Χειριστήριο",
        "Picture in picture" => "Εικόνα σε εικόνα",
        // misc
        "Remove" => "Αφαίρεση",
        "Protected" => "Προστατευμένο",
        "Install" => "Εγκατάσταση",
        "Pause" => "Παύση",
        "Resume" => "Συνέχεια",
        "Delete" => "Διαγραφή",
        "Working…" => "Εργασία…",
        _ => en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greek_dictionary_and_fallback() {
        assert_eq!(tr("el", "Live TV"), "Ζωντανή TV");
        assert_eq!(tr("el", "My List"), "Η Λίστα Μου");
        assert_eq!(tr("en", "Live TV"), "Live TV");
        // Unknown strings fall back to the English source, never blank.
        assert_eq!(tr("el", "Some addon message"), "Some addon message");
    }
}
