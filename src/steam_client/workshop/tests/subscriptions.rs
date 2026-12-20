//! Subscribe requests and the subscribed list.
use super::super::*;

fn page(total: u32, ids: &[u64]) -> CPublishedFile_GetUserFiles_Response {
    let mut response = CPublishedFile_GetUserFiles_Response::new();
    response.set_total(total);
    for id in ids {
        let mut detail = PublishedFileDetails::new();
        detail.set_publishedfileid(*id);
        response.publishedfiledetails.push(detail);
    }
    response
}

#[test]
fn requests_name_the_subscription_list() {
    let on = subscribe_request(42, 480);
    assert_eq!(
        (on.publishedfileid(), on.list_type(), on.appid()),
        (42, 1, 480)
    );
    let off = unsubscribe_request(42, 480);
    assert_eq!(
        (off.publishedfileid(), off.list_type(), off.appid()),
        (42, 1, 480)
    );
    let list = subscribed_request(7, 480, 2);
    assert_eq!(
        (list.steamid(), list.appid(), list.type_(), list.page()),
        (7, 480, "mysubscriptions", 2)
    );
}

#[test]
fn pages_collect_until_complete() {
    let mut ids = Vec::new();
    assert!(add_subscribed_page(&mut ids, &page(3, &[1, 2])));
    assert!(!add_subscribed_page(&mut ids, &page(3, &[2, 3])));
    assert_eq!(ids, [1, 2, 3]);
}

#[test]
fn empty_or_repeated_page_ends() {
    let mut ids = Vec::new();
    assert!(!add_subscribed_page(&mut ids, &page(5, &[])));
    assert!(add_subscribed_page(&mut ids, &page(5, &[1])));
    assert!(!add_subscribed_page(&mut ids, &page(5, &[1, 0])));
    assert_eq!(ids, [1]);
}
