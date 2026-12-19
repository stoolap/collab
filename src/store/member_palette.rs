use super::*;

impl Session {
    /// Keep active members' colours. Use vacant slots before reusing the
    /// colours of absent members, so they can return to the same colour.
    pub(crate) fn sync_member_palette(&self, names: &[String]) -> Result<HashMap<String, u8>> {
        self.atomic(|| {
            let mut kept: [Option<String>; 10] = Default::default();
            let mut rows = self.db.query("SELECT slot, name FROM member_palette", ())?;
            while rows.advance() {
                let row = rows.current_row();
                if let Some(slot) = kept.get_mut(int(row, 0) as usize) {
                    *slot = Some(text(row, 1).to_owned());
                }
            }
            drop(rows);
            let mut slots = kept.each_ref().map(|name| name.as_deref());
            let active = |name: &str| names.iter().any(|n| n == name);
            let mut palette = HashMap::new();
            for name in names {
                let name = name.as_str();
                if let Some(slot) = slots.iter().position(|&n| n == Some(name)) {
                    palette.insert(name.to_owned(), slot as u8);
                    continue;
                }
                let Some(slot) = slots.iter().position(Option::is_none).or_else(|| slots.iter().position(|n| n.is_some_and(|n| !active(n)))) else {
                    continue;
                };
                self.db.execute(
                    "INSERT INTO member_palette (slot, name) VALUES ($1, $2) ON CONFLICT (slot) DO UPDATE SET name = EXCLUDED.name",
                    (slot as i64, name),
                )?;
                slots[slot] = Some(name);
                palette.insert(name.to_owned(), slot as u8);
            }
            Ok(palette)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_slots_are_unique_and_survive_reopen_and_roster_order() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("project").display());
        let mut names: Vec<String> = (0..10).map(|i| format!("member-{i}")).collect();
        let palette = {
            let db = Database::open(&dsn).unwrap();
            init_schema(&db).unwrap();
            let s = Session::new(db).unwrap();
            let palette = s.sync_member_palette(&names).unwrap();
            assert_eq!(palette.values().copied().collect::<std::collections::BTreeSet<_>>(), (0..10).collect());
            assert!(!s.known(&names[0]).unwrap(), "palette allocation does not create an agent or a session");
            palette
        };
        let s = Session::new(Database::open(&dsn).unwrap()).unwrap();
        names.reverse();
        assert_eq!(s.sync_member_palette(&names).unwrap(), palette);
        names.insert(0, "extra".into());
        assert_eq!(s.sync_member_palette(&names).unwrap(), palette, "an earlier unassigned member cannot displace an active slot");
        let absent = names.pop().unwrap();
        let next = s.sync_member_palette(&names).unwrap();
        assert_eq!(next["extra"], palette[&absent]);
        for name in &names[1..] {
            assert_eq!(next[name], palette[name]);
        }
        names.push(absent.clone());
        assert_eq!(s.sync_member_palette(&names).unwrap(), next, "a returning member without a free slot uses the fallback");
        let leaves = names.remove(1);
        let returned = s.sync_member_palette(&names).unwrap();
        assert_eq!(returned[&absent], next[&leaves]);
        assert_eq!(returned["extra"], next["extra"]);
    }

    #[test]
    fn a_returning_member_keeps_a_slot_until_it_is_reassigned_and_renames_move_it() {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db).unwrap();
        let names = |members: &[&str]| members.iter().map(|&n| n.to_owned()).collect::<Vec<_>>();
        let initial = s.sync_member_palette(&names(&["ann", "bob"])).unwrap();
        let next = s.sync_member_palette(&names(&["cy", "bob"])).unwrap();
        assert_ne!(next["cy"], initial["ann"]);
        let returning = s.sync_member_palette(&names(&["ann", "bob"])).unwrap();
        assert_eq!(returning, initial);
        // Cy's dormant palette slot does not make the destination a known member.
        s.join("ann").unwrap();
        s.rename_member("ann", "cy", false).unwrap();
        assert_eq!(s.sync_member_palette(&names(&["cy", "bob"])).unwrap()["cy"], initial["ann"]);
        s.rename_member("cy", "ann", true).unwrap();
        assert_eq!(s.sync_member_palette(&names(&["ann", "bob"])).unwrap(), initial);
    }
}
