use crate::{Error, message::Message};

use super::{Handler, HandlerId, Ptr};

struct MyString(String);
struct MyI32(i32);
struct MyBool(bool);

impl Handler for MyString {
    fn id(&self) -> HandlerId {
        "String".into()
    }
    fn receive(&mut self, ctx: super::ProcessingCtx, msg: Message) -> Result<(), Error> {
        Ok(())
    }
}

impl Handler for MyI32 {
    fn id(&self) -> HandlerId {
        "I32".into()
    }
    fn receive(&mut self, ctx: super::ProcessingCtx, msg: Message) -> Result<(), Error> {
        Ok(())
    }
}

impl Handler for MyBool {
    fn id(&self) -> HandlerId {
        "Bool".into()
    }
    fn receive(&mut self, ctx: super::ProcessingCtx, msg: Message) -> Result<(), Error> {
        Ok(())
    }
}

#[test]
fn aggregation_1_and_1() {
    let a = Ptr::new(MyString("ABC".to_string()));
    let b = Ptr::new(MyI32(123));

    a.aggregate(&b);
    assert!(Ptr::ptr_eq(&a, &b));
}

#[test]
fn aggregation_group() {
    let a = Ptr::new(MyString("ABC".to_string()));
    let b = Ptr::new(MyI32(123));
    let c = Ptr::new(MyBool(true));

    a.aggregate(&b);
    a.aggregate(&c); // (2) + (1)
    assert!(Ptr::ptr_eq(&a, &b));
    assert!(Ptr::ptr_eq(&a, &c));
    assert!(Ptr::ptr_eq(&c, &b));

    let a = Ptr::new(MyString("ABC".to_string()));
    let b = Ptr::new(MyI32(123));
    let c = Ptr::new(MyBool(true));

    a.aggregate(&b);
    c.aggregate(&a); // (1) + (2)
    assert!(Ptr::ptr_eq(&a, &b));
    assert!(Ptr::ptr_eq(&a, &c));
    assert!(Ptr::ptr_eq(&c, &b));
}

struct DropLoud<const C: char>;
impl<const C: char> Drop for DropLoud<C> {
    fn drop(&mut self) {
        println!("dropping {}", C);
    }
}
impl<const C: char> Handler for DropLoud<C> {
    fn id(&self) -> HandlerId {
        (&*String::leak(format!("Drop::{C}"))).into()
    }
    fn receive(&mut self, ctx: super::ProcessingCtx, msg: Message) -> Result<(), Error> {
        Ok(())
    }
}

#[test]
fn aggregation_drop_together() {
    let a = Ptr::new(DropLoud::<'a'>);
    let b = Ptr::new(DropLoud::<'b'>);
    let c = Ptr::new(DropLoud::<'c'>);

    a.aggregate(&b);
    c.aggregate(&a); // (1) + (2)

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

    dbg!(a.fmt());

    a.aggregate(&b);

    dbg!(a.fmt());

    println!("1.");
    drop(b2);
    println!("2.");
    drop(a);
    println!("3.");
    drop(b);
}

#[test]
fn get_object() {
    let a = Ptr::new(MyString("ABC".to_string()));
    let b = Ptr::new(MyI32(123));

    a.aggregate(&b);

    let a2 = b.get_object::<MyString>().expect("could not be retrieved");
    assert!(Ptr::ptr_eq(&a2, &a));
}
