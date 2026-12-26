//! The macOS Help menu's search field also lists the guides, under Help Topics. A chosen topic opens its page on the site.

use std::ptr::NonNull;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSUserInterfaceItemSearching};
use objc2_foundation::{NSArray, NSInteger, NSNumber, NSString};

use crate::files::{COLLAB_HELP, browse};
use crate::help::{self, Topic};

type Open = fn(&str) -> Result<(), String>;

struct Guides {
    topics: Vec<Topic>,
    open: Open,
}

define_class!(
    // SAFETY: NSObject has no rules for a subclass. AppKit can search on another thread: the fields do not change and are `Sync`.
    #[unsafe(super(NSObject))]
    #[name = "CollabHelpSearch"]
    #[ivars = Guides]
    struct HelpSearch;

    // SAFETY: NSObject has these methods.
    unsafe impl NSObjectProtocol for HelpSearch {}

    // SAFETY: Each method has the types that AppKit declares for its selector.
    unsafe impl NSUserInterfaceItemSearching for HelpSearch {
        #[unsafe(method(searchForItemsWithSearchString:resultLimit:matchedItemHandler:))]
        fn search(&self, query: &NSString, limit: NSInteger, found: &DynBlock<dyn Fn(NonNull<NSArray>)>) {
            let places = help::search(&self.ivars().topics, &query.to_string(), usize::try_from(limit).unwrap_or(0));
            let items: Vec<_> = places.into_iter().map(NSNumber::new_usize).collect();
            let items = NSArray::from_retained_slice(&items);
            found.call((NonNull::from(&*items).cast(),));
        }

        #[unsafe(method_id(localizedTitlesForItem:))]
        fn titles(&self, item: &AnyObject) -> Retained<NSArray<NSString>> {
            let title = self.topic(item).map_or("", |topic| &topic.title);
            NSArray::from_retained_slice(&[NSString::from_str(title)])
        }

        #[unsafe(method(performActionForItem:))]
        fn perform(&self, item: &AnyObject) {
            if let Some(topic) = self.topic(item) {
                self.open(&topic.path);
            }
        }

        #[unsafe(method(showAllHelpTopicsForSearchString:))]
        fn show_all(&self, _: &NSString) {
            self.open("");
        }
    }
);

impl HelpSearch {
    fn new(open: Open) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Guides { topics: help::topics(), open });
        // SAFETY: This is NSObject's `init` on a new object whose fields are set.
        unsafe { msg_send![super(this), init] }
    }

    /// An item is the place of its topic, so it can name no address outside the guides.
    fn topic(&self, item: &AnyObject) -> Option<&Topic> {
        self.ivars().topics.get(item.downcast_ref::<NSNumber>()?.as_usize())
    }

    fn open(&self, path: &str) {
        if let Err(error) = (self.ivars().open)(&format!("{COLLAB_HELP}{path}")) {
            eprintln!("Could not open a Collab Help topic in the browser: {error}");
        }
    }
}

/// Add the guides to the Help menu's search for as long as the app runs.
pub(crate) fn register(main: MainThreadMarker) {
    let search = HelpSearch::new(browse);
    NSApplication::sharedApplication(main).registerUserInterfaceItemSearchHandler(ProtocolObject::from_ref(&*search));
    // AppKit does not keep the handler.
    std::mem::forget(search);
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use block2::RcBlock;

    use super::*;

    thread_local! {
        static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn record(address: &str) -> Result<(), String> {
        OPENED.with_borrow_mut(|opened| opened.push(address.to_owned()));
        Ok(())
    }

    fn opened() -> Vec<String> {
        OPENED.take()
    }

    fn find(search: &HelpSearch, query: &str, limit: NSInteger) -> Vec<Retained<AnyObject>> {
        let found = Rc::new(RefCell::new(Vec::new()));
        let result = found.clone();
        let block = RcBlock::new(move |items: NonNull<NSArray>| {
            // SAFETY: The handler gives a live array for the time of the call.
            result.borrow_mut().extend(unsafe { items.as_ref() }.to_vec());
        });
        search.searchForItemsWithSearchString_resultLimit_matchedItemHandler(&NSString::from_str(query), limit, &block);
        found.take()
    }

    fn title(search: &HelpSearch, item: &AnyObject) -> String {
        // SAFETY: The handler checks the type of the item.
        let titles = unsafe { search.localizedTitlesForItem(item) };
        assert_eq!(titles.count(), 1);
        titles.objectAtIndex(0).to_string()
    }

    fn perform(search: &HelpSearch, item: &AnyObject) {
        // SAFETY: The handler checks the type of the item.
        unsafe { search.performActionForItem(item) };
    }

    #[test]
    fn help_menu_opens_the_page_of_a_found_topic() {
        let search = HelpSearch::new(record);
        let items = find(&search, "Start DOCKER", 8);
        assert_eq!(title(&search, &items[0]), "Desktop app: Start in Docker");
        assert!(opened().is_empty(), "a search opened a page");
        perform(&search, &items[0]);
        assert_eq!(opened(), ["https://cllb.sh/desktop.html#start-in-docker"]);
        search.showAllHelpTopicsForSearchString(&NSString::from_str("docker"));
        assert_eq!(opened(), ["https://cllb.sh/"]);
        assert_eq!(find(&search, "docker", 2).len(), 2);
        assert!(find(&search, "docker", 0).is_empty() && find(&search, "docker", -1).is_empty() && find(&search, "", 8).is_empty());
    }

    #[test]
    fn help_menu_opens_only_the_addresses_of_its_topics() {
        let search = HelpSearch::new(record);
        let topics = help::topics();
        for (place, topic) in topics.iter().enumerate() {
            let item = NSNumber::new_usize(place);
            assert_eq!(title(&search, &item), topic.title);
            perform(&search, &item);
            assert_eq!(opened(), [format!("https://cllb.sh/{}", topic.path)]);
        }
        let outside = NSNumber::new_usize(topics.len());
        let address = NSString::from_str("https://example.com/");
        for item in [&*outside as &AnyObject, &*address] {
            assert_eq!(title(&search, item), "");
            perform(&search, item);
        }
        assert!(opened().is_empty());
    }
}
