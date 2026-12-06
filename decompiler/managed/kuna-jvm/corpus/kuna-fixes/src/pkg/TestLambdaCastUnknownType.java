package pkg;

import lib.LambdaShape;

public class TestLambdaCastUnknownType {
   interface Test<T> {
      boolean test(T value);
   }

   static class Member<T> {
      Member<T> whenNot(Test<? super T> test) {
         return this;
      }
   }

   static Member<LambdaShape> from() {
      return new Member<>();
   }

   public static void members() {
      Test<LambdaShape> isEmpty = shape -> shape == null || shape.isEmpty();
      from().whenNot(isEmpty);
   }
}
