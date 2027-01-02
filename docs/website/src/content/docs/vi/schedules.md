---
title: "Prompt theo lịch"
description: "Đặt lịch prompt tác nhân chạy một lần hoặc lặp lại, chọn đích thực thi, mở rộng prompt và kiểm soát việc gửi tương lai bằng tạm dừng và tiếp tục."
---

Prompt theo lịch giữ cấu hình thực thi tương lai trên bộ điều khiển. Chúng có thể tiếp tục một cuộc trò chuyện hiện có hoặc tạo cuộc trò chuyện mới với trình thực thi, thư mục và mô hình đã lưu.

## Tạo lịch chạy {#create-a-schedule}

Mở **Thao tác khác > Prompt theo lịch**. Chọn đích, prompt, chế độ chạy một lần hay lặp lại, và việc cần làm nếu cuộc trò chuyện hiện có đang bận. Hãy kiểm tra trình thực thi hiển thị trong biểu mẫu và danh sách trước khi lưu. Sau khi lưu, trình soạn vẫn mở. Dùng mũi tên để quay lại danh sách hoặc mở **Các lần chạy** để xem lịch sử của prompt.

Trong danh sách lịch chạy, nhấp vào **Tên**, **Gửi tới**, **Lần chạy tới**, **Lần chạy trước** hoặc **Đang bật** để sắp xếp (lần nhấp thứ ba quay lại thứ tự đã lưu). Sắp xếp không đổi thứ tự đã lưu; không thể đổi thứ tự thủ công khi đang sắp xếp. **Lần chạy trước** hiển thị thời gian tương đối như "3 giờ trước".

Để gửi prompt trì hoãn trong một cuộc trò chuyện đã tồn tại, hãy dùng:

```text
/in 30m Check the build result and summarize any failures.
```

Khoảng thời gian dùng ngày, giờ và phút theo thứ tự, như `1d2h30m`, không có khoảng trắng. Độ trễ một lần nằm trong khoảng từ một phút đến 365 ngày. Chu kỳ lặp do tác nhân tạo hỗ trợ từ một phút đến 3.650 ngày. Thời điểm xác định rõ yêu cầu giá trị có kèm múi giờ; thời điểm kết thúc của lịch lặp được tính cả mốc cuối.

Nếu cuộc trò chuyện đang bận, có đầu vào đang chờ hoặc hàng đợi đang tạm dừng, **Chờ** lưu đầu vào để gửi sau còn **Bỏ qua** bỏ lần kích hoạt đó. Trình soạn mặc định chọn **Chờ** cho lịch mới nhắm vào cuộc trò chuyện đã có. Tạm dừng lịch không làm thay đổi đầu vào đã nằm trong hàng đợi.

Trong mọi chế độ cuộc trò chuyện, **`/in` luôn bỏ qua việc gửi** khi cuộc trò chuyện đang bận, có đầu vào đang chờ hoặc hàng đợi đang tạm dừng (dùng quy tắc Bỏ qua). Hãy dùng trình soạn và chọn **Chờ** nếu bạn muốn prompt phải chờ.

## Lệnh Shell và Notes trì hoãn {#delayed-shell-commands-and-notes}

**Trong cuộc trò chuyện Shell đã lưu, `/in` để một lệnh chạy không người giám sát ở trạng thái chờ.** Hãy xem lại nó trong **Thao tác khác > Prompt theo lịch** và tạm dừng trước lần gửi nếu bạn không còn muốn nó chạy. Trong Notes, đầu vào trì hoãn tạo ra một ghi chú.

- Thời điểm yêu cầu được làm tròn lên tới phút. Garcon tiêu thụ một khoảng trắng phân cách sau khoảng thời gian, tính CRLF là một khoảng trắng, và giữ nguyên phần khoảng trắng còn lại của nội dung.
- Khi gửi, mẫu được mở rộng và Shell dùng thư mục làm việc đã xác nhận tại thời điểm đó của cuộc trò chuyện. Đường dẫn tuyệt đối và tiền tố `/md` được phép. Garcon không phân tích lại nội dung để tìm thao tác của ô soạn tin nhắn. Ví dụ, `/in 5m /clear` truyền `/clear` cho shell như một lệnh.
- Chủ sở hữu và chế độ đã lưu phải vẫn khớp. Hãy tạo lại lịch để nhắm tới chế độ khác. Khi bạn sửa lịch hiện có, chủ sở hữu và chế độ đã ghi nhận ban đầu vẫn giữ nguyên.
- Các tác vụ chạy một lần bị lỡ, bị bỏ qua và thất bại không bao giờ được thử lại. Chỉ đầu vào đã gửi mới vào lịch sử gốc, không kèm phần vỏ `/in`.

## Tên, tiêu đề và prompt {#names-titles-and-prompts}

Tên tác vụ tùy chọn chỉ dùng gắn nhãn trong danh sách. Với tác vụ tạo cuộc trò chuyện mới, **Đặt tiêu đề cuộc trò chuyện tùy chỉnh** hỗ trợ `{{chat_id}}`, `{{current_date}}` và `{{current_date_local}}`. Lịch trên cuộc trò chuyện hiện có không đổi tên đích của nó.

Hãy chèn prompt trong trình soạn lịch để token ngày và ID cuộc trò chuyện được phân giải lúc gửi. Đối số và đường dẫn dự án mở rộng lúc chèn; thay đổi prompt sau đó không viết lại tác vụ đã lưu. Ngày UTC và ngày theo giờ bộ điều khiển lấy từ cùng một thời điểm gửi, không lấy từ đồng hồ trình duyệt hay trình thực thi.

## Tạm dừng và tiếp tục {#pause-and-resume}

Trong một cuộc trò chuyện, mở **Tác vụ theo lịch** trong khay của ô soạn tin nhắn để tìm, quản lý hoặc thêm tác vụ cho cuộc trò chuyện đó. Số đếm hiện số tác vụ đang bật. Các tác vụ đã tạm dừng cũng xuất hiện trong bảng chọn.

Một prompt cuộc trò chuyện chạy một lần do quy trình tạo có thể bị xóa hoặc tạm dừng hẳn. Bạn không thể sửa nó hoặc tiếp tục lại sau khi đã tạm dừng.

Dùng công tắc bên cạnh prompt theo lịch. Cấu hình, vị trí và trạng thái tạm dừng tồn tại qua các lần khởi động lại bộ điều khiển. Lịch sử chỉ gồm 200 kết quả gửi gần nhất trên toàn không gian làm việc kể từ khi bộ điều khiển khởi động. Tạm dừng chỉ ngăn việc gửi trong tương lai, không ngăn công việc đã được nhận, đã bắt đầu hoặc đã xếp hàng. Công tắc vẫn dùng được khi trình thực thi ngoại tuyến.

Khi tiếp tục, tác vụ lặp lại dùng mốc kế tiếp theo tần suất chạy ban đầu. Các lần kích hoạt bị tạm dừng được bỏ qua mà không chạy bù. Tác vụ chạy một lần đã quá hạn trong lúc tạm dừng cần một thời điểm trong tương lai; một lịch lặp đã hết hạn cần ngày kết thúc mới. Sửa tác vụ đang tạm dừng sẽ giữ nó ở trạng thái tạm dừng.

## Lịch quy trình {#workflow-schedules}

Prompt định giờ nằm trong Prompt theo lịch. Việc thiết lập lịch cho [quy trình đã lưu](/vi/workflows/) từ hộp thoại Quy trình đang được hoãn lại. Một lịch quy trình đã xuất bản đã tồn tại vẫn ghim vào bản sửa đổi mà nó đã phê duyệt. Các khung giờ bị lỡ được bỏ qua. CLI có thể liệt kê những lịch này và hiện lịch sử của chúng. Việc đăng ký lịch và bật lại yêu cầu phê duyệt trên trình duyệt.

Bản lưu sau không thay thế bản lưu đã ghim. Một lịch hiển thị **Dùng bản lưu trước đó** kèm **Xem lại và cập nhật** trong Prompt theo lịch và dưới quy trình của nó trong Quy trình khi bản lưu ghim tụt hậu so với bản mới nhất. Phần xem lại hiển thị thay đổi mã nguồn, đầu vào hiện tại và đề xuất, đích và giới hạn khởi chạy, đồng thời yêu cầu một lần xem trước mới. ID lịch, tên, trạng thái bật, tần suất chạy, mốc kết thúc và số lần kích hoạt còn lại giữ cố định. Không cấp thêm lần kích hoạt nào. Hủy để nguyên ghim ban đầu không đổi. Các lịch đã hết lượt kích hoạt có thể bị xóa nhưng không thể bật lại. Để đổi tần suất chạy, mốc kết thúc, tên hoặc số lượt kích hoạt, hãy tạm dừng hoặc xóa lịch cũ.

## Kiểm tra các lần chạy {#inspect-runs}

```sh
garcon-cli schedule list --json
garcon-cli schedule history --limit 50 --json
```

Một lần khởi chạy quy trình thành công ghi lại `started-workflow` và một `workflowRunId`. Hãy mở lần chạy đó từ thanh bên để kiểm tra kết quả.

Dùng lịch sử chạy để phân biệt các lần thử đã bắt đầu, đã bỏ qua và thất bại. Thiếu cuộc trò chuyện, trình thực thi không khả dụng, mô hình không hợp lệ hoặc việc gán nhà cung cấp đã bị thu hồi đều cần được sửa, không tự lùi về Local. Các lần chạy lỡ trong thời gian bộ điều khiển dừng hoạt động không được phát lại thành một hàng đợi tồn đọng không giới hạn.

Hãy xem lại giá trị mẫu trước khi đặt lịch lệnh Shell. Khi thay biến, Garcon không tự đặt giá trị trong dấu nháy phù hợp với cú pháp shell.
