use super::Ptr;

#[test]
fn aggregation_1_and_1() {
    let a = Ptr::new("ABC".to_string());
    let b = Ptr::new(123);

    a.attach(&b);
    assert!(Ptr::same_node(&a, &b));
}

#[test]
fn aggregation_group() {
    let a = Ptr::new("ABC".to_string());
    let b = Ptr::new(123);
    let c = Ptr::new(true);

    a.attach(&b);
    a.attach(&c); // (2) + (1)
    assert!(Ptr::same_node(&a, &b));
    assert!(Ptr::same_node(&a, &c));
    assert!(Ptr::same_node(&c, &b));

    let a = Ptr::new("ABC".to_string());
    let b = Ptr::new(123);
    let c = Ptr::new(true);

    a.attach(&b);
    c.attach(&a); // (1) + (2)
    assert!(Ptr::same_node(&a, &b));
    assert!(Ptr::same_node(&a, &c));
    assert!(Ptr::same_node(&c, &b));
}

struct DropLoud<const C: char>;
impl<const C: char> Drop for DropLoud<C> {
    fn drop(&mut self) {
        println!("dropping {}", C);
    }
}

#[test]
fn aggregation_drop_together() {
    let a = Ptr::new(DropLoud::<'a'>);
    let b = Ptr::new(DropLoud::<'b'>);
    let c = Ptr::new(DropLoud::<'c'>);

    a.attach(&b);
    c.attach(&a); // (1) + (2)

    println!("1.");
    drop(c);
    println!("2.");
    drop(a);
    println!("3.");
    drop(b);
}

#[test]
fn unsymmertric() {
    let a = Ptr::new(DropLoud::<'a'>);
    let b = Ptr::new(DropLoud::<'b'>);
    let b2 = b.clone();

    // dbg!(a.fmt());

    a.attach(&b);

    // dbg!(a.fmt());

    println!("1.");
    drop(b2);
    println!("2.");
    drop(a);
    println!("3.");
    drop(b);
}

#[test]
fn get_object() {
    let a = Ptr::new("ABC".to_string());
    let b = Ptr::new(123);

    a.attach(&b);

    let a2 = b.get_object::<String>().expect("could not be retrieved");
    assert!(Ptr::ptr_eq(&a2, &a));
}
